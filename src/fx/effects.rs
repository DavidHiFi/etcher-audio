//! The effects themselves. Each one works on interleaved float audio at the
//! route's own rate and channel count. Parameters arrive in catalogue order,
//! already clamped to their range.

use super::catalogue::{self, Kind};
use std::f32::consts::PI;
use std::sync::atomic::{AtomicU32, Ordering};

// ---------------------------------------------------------------- helpers

pub fn db(x: f32) -> f32 {
    10f32.powf(x / 20.0)
}

pub fn to_db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

/// One-pole smoothing coefficient for a time constant in milliseconds.
fn coef(ms: f32, rate: f32) -> f32 {
    if ms <= 0.0 {
        0.0
    } else {
        (-1.0 / (ms * 0.001 * rate)).exp()
    }
}

/// Parameter `i` from a settings slice, or `d` when the slice is shorter
/// (older saves, direct callers), so no `set()` index can panic.
fn at(p: &[f32], i: usize, d: f32) -> f32 {
    p.get(i).copied().unwrap_or(d)
}

fn mixed(dry: f32, wet: f32, mix: f32) -> f32 {
    dry + (wet - dry) * mix
}

/// How much sound (ms) Beat Repeat keeps for repeating, the longest take
/// (ms) the Looper records, and the tempo (bpm) synced effects and plug-ins
/// follow. Settings pushed at boot and on save (serve.rs); buffers are sized
/// from the first two when a device is built, so a change to those applies
/// to devices built after it. Tempo is read live wherever it is used.
static REPEAT_HISTORY_MS: AtomicU32 = AtomicU32::new(2500);
static LOOPER_MAX_MS: AtomicU32 = AtomicU32::new(20000);
static TEMPO_BPM: AtomicU32 = AtomicU32::new(120);

pub fn set_repeat_history_ms(ms: u32) {
    REPEAT_HISTORY_MS.store(ms.clamp(1000, 10000), Ordering::Relaxed);
}

pub fn set_looper_max_ms(ms: u32) {
    LOOPER_MAX_MS.store(ms.clamp(1000, 120000), Ordering::Relaxed);
}

pub fn set_tempo_bpm(bpm: u32) {
    let bpm = bpm.clamp(30, 300);
    TEMPO_BPM.store(bpm, Ordering::Relaxed);
    etcher_fx::set_tempo_bpm(bpm);
}

pub fn tempo_bpm() -> f32 {
    TEMPO_BPM.load(Ordering::Relaxed) as f32
}

/// Beat Repeat's slice length in ms: the Slice length setting, or when
/// synced the chosen part of a bar (4 beats at `tempo`), never longer than
/// `ring_ms`. Choices: 1/16, 1/8, 3/16, 1/4, 3/8, 1/2, 3/4, 1 bar, 2 bars,
/// 4 bars; an out-of-range pick falls back to 1/4.
fn repeat_slice_ms(sync: bool, interval_idx: usize, slice_param_ms: f32, tempo: f32, ring_ms: f32) -> f32 {
    if !sync {
        return slice_param_ms;
    }
    const BARS: [f32; 10] = [0.0625, 0.125, 0.1875, 0.25, 0.375, 0.5, 0.75, 1.0, 2.0, 4.0];
    let frac = BARS.get(interval_idx).copied().unwrap_or(0.25);
    let tempo = if tempo.is_finite() && tempo > 0.0 { tempo } else { 120.0 };
    let ms = frac * 4.0 * 60_000.0 / tempo;
    if ring_ms.is_finite() && ring_ms > 0.0 { ms.min(ring_ms) } else { ms }
}

/// Echo's repeat time in ms: the Time setting, or when synced the chosen
/// division of a bar (dotted divisions are 1.5x), never longer than
/// `ring_ms`. Choices: 1/2, 1/4, 1/4., 1/8, 1/8., 1/16; an out-of-range
/// pick falls back to 1/4.
fn echo_time_ms(sync: bool, div_idx: usize, time_param_ms: f32, tempo: f32, ring_ms: f32) -> f32 {
    if !sync {
        return time_param_ms;
    }
    const BARS: [f32; 6] = [0.5, 0.25, 0.375, 0.125, 0.1875, 0.0625];
    let frac = BARS.get(div_idx).copied().unwrap_or(0.25);
    let tempo = if tempo.is_finite() && tempo > 0.0 { tempo } else { 120.0 };
    let ms = frac * 4.0 * 60_000.0 / tempo;
    if ring_ms.is_finite() && ring_ms > 0.0 { ms.min(ring_ms) } else { ms }
}

/// Soft-limits past `knee` towards `knee + 1`, so a ringing filter or a
/// feedback loop can whistle but never run away.
fn soft_clip(x: f32, knee: f32) -> f32 {
    let a = x.abs();
    if a <= knee {
        x
    } else {
        let over = a - knee;
        (knee + over / (1.0 + over)).copysign(x)
    }
}

/// Small fast noise source for dropouts, line noise and crackle.
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

/// Second-order filter coefficients (the classic audio cookbook shapes).
#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Default for Biquad {
    fn default() -> Self {
        Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 }
    }
}

impl Biquad {
    fn norm(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        // A blown-up coefficient set (e.g. a huge alpha near Nyquist) must
        // degrade to a flat filter, never to inf/inf NaNs down the chain.
        if a0 == 0.0 || !a0.is_finite() {
            return Self::default();
        }
        Self { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    fn w(f: f32, rate: f32) -> (f32, f32) {
        let w0 = 2.0 * PI * f.clamp(5.0, rate * 0.49) / rate;
        (w0.cos(), w0.sin())
    }

    pub fn lowpass(f: f32, q: f32, rate: f32) -> Self {
        let (c, s) = Self::w(f, rate);
        let a = s / (2.0 * q);
        Self::norm((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    pub fn highpass(f: f32, q: f32, rate: f32) -> Self {
        let (c, s) = Self::w(f, rate);
        let a = s / (2.0 * q);
        Self::norm((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    /// All-pass: passes every frequency at the same level, but delays some
    /// more than others. Cascades of these are what a phaser sweeps.
    pub fn allpass(f: f32, q: f32, rate: f32) -> Self {
        let (c, s) = Self::w(f, rate);
        let a = s / (2.0 * q);
        Self::norm(1.0 - a, -2.0 * c, 1.0 + a, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    /// Notch: digs a narrow hole at one frequency.
    pub fn notch(f: f32, q: f32, rate: f32) -> Self {
        let (c, s) = Self::w(f, rate);
        let a = s / (2.0 * q);
        Self::norm(1.0, -2.0 * c, 1.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    /// Bell boost or cut; `octaves` is how wide the bell is.
    pub fn peak(f: f32, gain_db: f32, octaves: f32, rate: f32) -> Self {
        let (c, s) = Self::w(f, rate);
        let w0 = 2.0 * PI * f.clamp(5.0, rate * 0.49) / rate;
        let a_ = 10f32.powf(gain_db / 40.0);
        // Clamp the sinh argument: for a wide bell near Nyquist it passes
        // ~89 and overflows f32 to inf, and inf/inf in `norm` gave NaN
        // coefficients (the host then reset the whole chain every block).
        let arg = ((2f32.ln() / 2.0) * octaves * w0 / s).clamp(-80.0, 80.0);
        let al = s * arg.sinh();
        Self::norm(1.0 + al * a_, -2.0 * c, 1.0 - al * a_, 1.0 + al / a_, -2.0 * c, 1.0 - al / a_)
    }

    /// Shelf with resonance `q`: q = 1 is the fixed slope these shelves
    /// always had; higher q steepens the shelf (and peaks past the gain
    /// near the corner, as a resonant shelf does), lower q gentles it.
    pub fn lowshelf(f: f32, gain_db: f32, q: f32, rate: f32) -> Self {
        let (c, s) = Self::w(f, rate);
        let a = 10f32.powf(gain_db / 40.0);
        let al = s / 2.0 * 2f32.sqrt() / q.max(0.05);
        let k = 2.0 * a.sqrt() * al;
        Self::norm(
            a * ((a + 1.0) - (a - 1.0) * c + k),
            2.0 * a * ((a - 1.0) - (a + 1.0) * c),
            a * ((a + 1.0) - (a - 1.0) * c - k),
            (a + 1.0) + (a - 1.0) * c + k,
            -2.0 * ((a - 1.0) + (a + 1.0) * c),
            (a + 1.0) + (a - 1.0) * c - k,
        )
    }

    /// High shelf with resonance `q`; see `lowshelf`.
    pub fn highshelf(f: f32, gain_db: f32, q: f32, rate: f32) -> Self {
        let (c, s) = Self::w(f, rate);
        let a = 10f32.powf(gain_db / 40.0);
        let al = s / 2.0 * 2f32.sqrt() / q.max(0.05);
        let k = 2.0 * a.sqrt() * al;
        Self::norm(
            a * ((a + 1.0) + (a - 1.0) * c + k),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - k),
            (a + 1.0) - (a - 1.0) * c + k,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - k,
        )
    }

    /// How much this filter changes the level at frequency `f`, in dB.
    pub fn response_db(&self, f: f32, rate: f32) -> f32 {
        let w = 2.0 * std::f64::consts::PI * f as f64 / rate as f64;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let (b0, b1, b2, a1, a2) = (self.b0 as f64, self.b1 as f64, self.b2 as f64, self.a1 as f64, self.a2 as f64);
        let nr = b0 + b1 * c1 + b2 * c2;
        let ni = -(b1 * s1 + b2 * s2);
        let dr = 1.0 + a1 * c1 + a2 * c2;
        let di = -(a1 * s1 + a2 * s2);
        (10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10()) as f32
    }
}

#[derive(Clone, Copy, Default)]
pub struct BqState {
    z1: f32,
    z2: f32,
}

impl BqState {
    #[inline]
    pub fn run(&mut self, c: &Biquad, x: f32) -> f32 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }
}

/// Removes any slow offset a lopsided effect leaves behind.
#[derive(Clone, Copy, Default)]
struct DcBlock {
    x1: f32,
    y1: f32,
}

impl DcBlock {
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + 0.995 * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }
}

fn frames(buf: &[f32], ch: usize) -> usize {
    buf.len() / ch.max(1)
}

fn frame_peak(buf: &[f32], ch: usize, f: usize) -> f32 {
    buf[f * ch..f * ch + ch].iter().fold(0f32, |m, x| m.max(x.abs()))
}

/// Tests only: while set, a "test-hold" effect stalls, like a plugin that hangs.
#[cfg(test)]
pub static HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tests only: serialises every test that drives `HOLD` (and the pool
/// enabled seam), so parallel tests cannot release each other's stuck
/// chains mid-assertion.
#[cfg(test)]
pub static HOLD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
struct Hold;

#[cfg(test)]
impl Effect for Hold {
    fn set(&mut self, _p: &[f32]) {}
    fn process(&mut self, _buf: &mut [f32]) {
        while HOLD.load(std::sync::atomic::Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

// ---------------------------------------------------------------- the trait

pub trait Effect: Send {
    /// New settings, in the catalogue's order.
    fn set(&mut self, p: &[f32]);
    fn process(&mut self, buf: &mut [f32]);
    /// How far the effect is turning the sound down right now, in dB.
    fn reduction(&self) -> f32 {
        0.0
    }
    /// How many frames this step holds the sound back, at the session rate,
    /// on the main path. 0 for almost everything; only look-ahead effects
    /// and plug-ins delay the sound.
    fn latency_samples(&self) -> u32 {
        0
    }
    /// A plugin's whole step from effects.json (saved state and all), with its
    /// place in the chain. Built-in effects take `set` instead.
    fn configure(&mut self, _e: &super::EffectCfg, _path: &[usize]) {}
    /// The notes and controller moves for the next block, when this effect is
    /// the instrument of a MIDI track. Only plugins take them; the next
    /// `process` call is the block they belong to.
    fn midi(&mut self, _events: &[crate::miditrack::Timed]) {}
    /// This block's sidechain sound (the same shape as the block), handed
    /// over just before `process` runs. Empty means "listen to yourself".
    /// Only the Tube compressor and the Noise gate take it.
    fn set_sidechain(&mut self, _buf: &[f32]) {}
    /// True while a plugin is still loading and would let the sound past
    /// untouched. Built-in effects are ready at once.
    fn warming(&mut self) -> bool {
        false
    }
    /// The sound going past while this effect is switched off. Effects that
    /// play back what they heard (Beat repeat) keep their memory fresh here so
    /// they can start the instant they are switched on. Nothing is changed.
    fn listen(&mut self, _buf: &[f32]) {}
    /// True while a plugin must keep running even in silence: it is still
    /// loading, its window is open, or a knob move waits for its next block.
    fn busy(&mut self) -> bool {
        false
    }
    /// The tail the plugin says it has, in frames (0: none, or never ends).
    fn tail(&self) -> u32 {
        0
    }
    /// What this step costs (ms a block) and whether it sleeps, for the page.
    fn report(&mut self, _cost_ms: f32, _asleep: bool) {}
    /// Whether a switched-off plugin can be let go without losing a change
    /// made in its own window.
    fn can_unload(&self) -> bool {
        true
    }
    /// The sound going past, for devices that show it (Spectrum, Tuner).
    fn tap(&self) -> Option<std::sync::Arc<etcher_fx::measure::Tap>> {
        None
    }
    /// What it puts out, for devices that move other devices' settings.
    fn drive(&self) -> Option<std::sync::Arc<etcher_fx::modulate::Drive>> {
        None
    }
}

/// Build one effect for a route running at `rate` with `ch` channels.
pub fn make(kind: &str, rate: f32, ch: usize) -> Option<Box<dyn Effect>> {
    let ch = ch.max(1);
    #[cfg(test)]
    if kind == "test-hold" {
        return Some(Box::new(Hold));
    }
    let k: &Kind = catalogue::find(kind)?;
    let mut fx: Box<dyn Effect> = match kind {
        "equaliser" => Box::new(Equaliser::new(rate, ch)),
        "eq8" => Box::new(Eq8Fx::new(rate, ch)),
        "channel-eq" => Box::new(ChannelEq::new(rate, ch)),
        "tube-compressor" => Box::new(TubeCompressor::new(rate, ch)),
        "de-esser" => Box::new(DeEsser::new(rate, ch)),
        "gate" => Box::new(Gate::new(rate, ch)),
        "limiter" => Box::new(Limiter::new(rate, ch)),
        "volume" => Box::new(Volume::new(rate, ch)),
        "pitch" => Box::new(Pitch::new(rate, ch)),
        "lofi" => Box::new(Lofi::new(rate, ch)),
        "bitcrush" => Box::new(Bitcrush::new(ch)),
        "reverb" => Box::new(Reverb::new(rate, ch)),
        "phone" => Box::new(Phone::new(rate, ch)),
        "tape-stop" => Box::new(TapeStop::new(rate, ch)),
        "censor" => Box::new(Censor::new(rate, ch)),
        "repeat" => Box::new(Repeat::new(rate, ch)),
        "looper" => Box::new(Looper::new(rate, ch)),
        "width" => Box::new(Width::new(rate, ch)),
        "delay" => Box::new(Delay::new(rate, ch)),
        "speaker" => Box::new(Speaker::new(rate, ch)),
        "distortion" => Box::new(Distortion::new(rate, ch)),
        "resonator" => Box::new(Resonator::new(rate, ch)),
        "auto-filter" => Box::new(AutoFilter::new(rate, ch)),
        "echo" => Box::new(Echo::new(rate, ch)),
        "chorus-ensemble" => Box::new(ChorusEnsemble::new(rate, ch)),
        "phaser-flanger" => Box::new(PhaserFlanger::new(rate, ch)),
        _ => Box::new(Shared { fx: etcher_fx::make(kind, rate, ch)?, now: k.defaults(), def: k.defaults() }),
    };
    fx.set(&k.defaults());
    Some(fx)
}

/// An effect from the `etcher-fx` crate, in this engine's shape.
struct Shared {
    fx: Box<dyn etcher_fx::Effect>,
    now: Vec<f32>,
    def: Vec<f32>,
}

impl Effect for Shared {
    fn set(&mut self, p: &[f32]) {
        for (i, v) in self.now.iter_mut().enumerate() {
            *v = p.get(i).copied().unwrap_or(self.def[i]);
        }
        self.fx.set(&self.now);
    }
    fn configure(&mut self, e: &super::EffectCfg, _path: &[usize]) {
        self.fx.load(&e.path);
    }
    fn warming(&mut self) -> bool {
        self.fx.warming()
    }
    fn process(&mut self, buf: &mut [f32]) {
        self.fx.process(buf);
    }
    fn reduction(&self) -> f32 {
        self.fx.reduction()
    }
    fn latency_samples(&self) -> u32 {
        self.fx.latency_samples()
    }
    fn set_sidechain(&mut self, buf: &[f32]) {
        self.fx.set_sidechain(buf);
    }
    fn tap(&self) -> Option<std::sync::Arc<etcher_fx::measure::Tap>> {
        self.fx.tap()
    }
    fn drive(&self) -> Option<std::sync::Arc<etcher_fx::modulate::Drive>> {
        self.fx.drive()
    }
}

// ---------------------------------------------------------------- equaliser

/// Low cut, low shelf, two bells, high shelf, high cut.
struct Equaliser {
    rate: f32,
    ch: usize,
    bands: [Biquad; 6],
    active: [bool; 6],
    st: Vec<[BqState; 6]>,
}

impl Equaliser {
    fn new(rate: f32, ch: usize) -> Self {
        Self { rate, ch, bands: [Biquad::default(); 6], active: [false; 6], st: vec![[BqState::default(); 6]; ch] }
    }
}

impl Effect for Equaliser {
    fn set(&mut self, p: &[f32]) {
        let r = self.rate;
        let (low_cut, low_f, low_g, m1_f, m1_g, m1_w, m2_f, m2_g, m2_w, hi_f, hi_g, high_cut) =
            (at(p, 0, 80.0), at(p, 1, 120.0), at(p, 2, 0.0), at(p, 3, 250.0), at(p, 4, 0.0), at(p, 5, 1.0), at(p, 6, 3500.0), at(p, 7, 0.0), at(p, 8, 1.0), at(p, 9, 10_000.0), at(p, 10, 0.0), at(p, 11, 20_000.0));
        self.bands = [
            Biquad::highpass(low_cut, 0.707, r),
            Biquad::lowshelf(low_f, low_g, 1.0, r),
            Biquad::peak(m1_f, m1_g, m1_w, r),
            Biquad::peak(m2_f, m2_g, m2_w, r),
            Biquad::highshelf(hi_f, hi_g, 1.0, r),
            Biquad::lowpass(high_cut, 0.707, r),
        ];
        let active = [
            low_cut > 20.5,
            low_g.abs() > 0.05,
            m1_g.abs() > 0.05,
            m2_g.abs() > 0.05,
            hi_g.abs() > 0.05,
            high_cut < 19_990.0 && high_cut < r * 0.45,
        ];
        // A band that was off kept frozen filter state; clear it on the
        // rising edge so re-enabling does not thump (as Utility's Bass
        // Mono already does on toggle-on).
        for b in 0..6 {
            if active[b] && !self.active[b] {
                for st in self.st.iter_mut() {
                    st[b] = BqState::default();
                }
            }
        }
        self.active = active;
    }

    fn process(&mut self, buf: &mut [f32]) {
        for f in 0..frames(buf, self.ch) {
            for c in 0..self.ch {
                let mut x = buf[f * self.ch + c];
                let st = &mut self.st[c];
                for b in 0..6 {
                    if self.active[b] {
                        x = st[b].run(&self.bands[b], x);
                    }
                }
                buf[f * self.ch + c] = x;
            }
        }
    }
}

// ---------------------------------------------------------------- Channel EQ

/// Live's Channel EQ: a rumble cut, a low shelf at 100 Hz, one sweepable
/// middle bell and a high shelf, then an output level.
struct ChannelEq {
    rate: f32,
    ch: usize,
    bands: [Biquad; 5],
    active: [bool; 5],
    st: Vec<[BqState; 5]>,
    out: f32,
    g: f32,
}

impl ChannelEq {
    fn new(rate: f32, ch: usize) -> Self {
        Self { rate, ch, bands: [Biquad::default(); 5], active: [false; 5], st: vec![[BqState::default(); 5]; ch], out: 1.0, g: 1.0 }
    }
}

impl Effect for ChannelEq {
    fn set(&mut self, p: &[f32]) {
        let r = self.rate;
        let (hp, low, mid_f, mid, high, out) = (at(p, 0, 0.0) >= 0.5, at(p, 1, 0.0), at(p, 2, 1000.0), at(p, 3, 0.0), at(p, 4, 0.0), at(p, 5, 0.0));
        // Two stages make the 80 Hz cut steep, as Live's is.
        let cut = Biquad::highpass(80.0, 0.707, r);
        self.bands = [cut, cut, Biquad::lowshelf(100.0, low, 1.0, r), Biquad::peak(mid_f, mid, 1.5, r), Biquad::highshelf(10_000.0f32.min(r * 0.4), high, 1.0, r)];
        let active = [hp, hp, low.abs() > 0.05, mid.abs() > 0.05, high.abs() > 0.05];
        // Clear a band's frozen state on its rising edge (see Equaliser).
        for b in 0..5 {
            if active[b] && !self.active[b] {
                for st in self.st.iter_mut() {
                    st[b] = BqState::default();
                }
            }
        }
        self.active = active;
        self.out = 10f32.powf(out / 20.0);
    }

    fn process(&mut self, buf: &mut [f32]) {
        let ch = self.ch;
        for f in 0..frames(buf, ch) {
            self.g += (self.out - self.g) * 0.002;
            for c in 0..ch {
                let mut x = buf[f * ch + c];
                let st = &mut self.st[c];
                for b in 0..5 {
                    if self.active[b] {
                        x = st[b].run(&self.bands[b], x);
                    }
                }
                buf[f * ch + c] = x * self.g;
            }
        }
    }
}

// ---------------------------------------------------------------- EQ Eight

/// Bell width in octaves for a resonance value Q.
fn q_to_oct(q: f32) -> f32 {
    2.0 * (1.0 / (2.0 * q.max(0.1))).asinh() / std::f32::consts::LN_2
}

/// Runs one band's cascaded sections over a single sound.
fn run_sections(st: &mut [BqState; 4], secs: &[Biquad; 4], n: usize, mut x: f32) -> f32 {
    for s in 0..n.min(4) {
        x = st[s].run(&secs[s], x);
    }
    x
}

/// Ableton's EQ Eight: eight bands, each with its own shape, place and cut or
/// boost. The shape numbers are Live's own, so a set copies over 1 to 1.
struct Eq8Fx {
    rate: f32,
    ch: usize,
    sections: [[Biquad; 4]; 8],
    count: [usize; 8],
    st: Vec<[[BqState; 4]; 8]>,
    /// Mid and Side filter memory per band, for bands routed there (stereo
    /// sound only; other channel counts treat every band as stereo).
    stm: [[BqState; 4]; 8],
    sts: [[BqState; 4]; 8],
    /// Per band: 0 stereo, 1 left only, 2 right only, 3 middle, 4 sides.
    routes: [u8; 8],
    out_t: f32,
    out_g: f32,
    /// What comes out, for the picture behind the curve.
    tap: std::sync::Arc<etcher_fx::measure::Tap>,
}

impl Eq8Fx {
    fn new(rate: f32, ch: usize) -> Self {
        Self {
            rate,
            ch,
            sections: [[Biquad::default(); 4]; 8],
            count: [0; 8],
            st: vec![[[BqState::default(); 4]; 8]; ch],
            stm: [[BqState::default(); 4]; 8],
            sts: [[BqState::default(); 4]; 8],
            routes: [0; 8],
            out_t: 1.0,
            out_g: 1.0,
            tap: etcher_fx::measure::Tap::behind(rate),
        }
    }

    /// Rebuild one band. `shape` is Live's Mode: 0 high pass 12, 1 high pass 24,
    /// 2 low shelf, 3 bell, 4 notch, 5 high shelf, 6 low pass 12, 7 low pass 24,
    /// 8 high pass 48, 9 low pass 48 (two cascaded 24 dB stages, as the 24s
    /// cascade two 12s).
    fn build(&mut self, on: bool, shape: f32, freq: f32, gain: f32, q: f32, band: usize) {
        self.count[band] = 0;
        if !on {
            return;
        }
        let r = self.rate;
        let f = freq.clamp(10.0, r * 0.49);
        // Cascaded shapes stack their resonant peaks (about Q each, in series
        // across bands too): at Q 20 with every band maxed the stages overflow
        // f32 to non-finite. Cap Q inside cascades; single sections keep the
        // full knob range, and shelf/peak shapes are bounded by their gain law.
        // The 24/48 dB cascades are Butterworth: staggered section Qs whose
        // product is 1/sqrt(2), so the labelled frequency is the -3 dB point.
        // The Q knob scales every section Q together (exact Butterworth at
        // q = 0.7071, the single-section -3 dB setting), capped at 4 as before.
        let res = q.max(0.05) / std::f32::consts::FRAC_1_SQRT_2;
        let mut add = |b: Biquad| {
            self.sections[band][self.count[band]] = b;
            self.count[band] += 1;
        };
        match shape as u32 {
            0 => add(Biquad::highpass(f, q, r)),
            1 => {
                for &bq in &[0.541_196_10f32, 1.306_562_97] {
                    add(Biquad::highpass(f, (bq * res).clamp(0.05, 4.0), r));
                }
            }
            2 => add(Biquad::lowshelf(f, gain, q, r)),
            3 => add(Biquad::peak(f, gain, q_to_oct(q), r)),
            4 => add(Biquad::notch(f, q, r)),
            5 => add(Biquad::highshelf(f, gain, q, r)),
            6 => add(Biquad::lowpass(f, q, r)),
            8 => {
                for &bq in &[0.509_795_58f32, 0.601_344_89, 0.900_968_87, 2.562_915_45] {
                    add(Biquad::highpass(f, (bq * res).clamp(0.05, 4.0), r));
                }
            }
            9 => {
                for &bq in &[0.509_795_58f32, 0.601_344_89, 0.900_968_87, 2.562_915_45] {
                    add(Biquad::lowpass(f, (bq * res).clamp(0.05, 4.0), r));
                }
            }
            _ => {
                for &bq in &[0.541_196_10f32, 1.306_562_97] {
                    add(Biquad::lowpass(f, (bq * res).clamp(0.05, 4.0), r));
                }
            }
        }
    }
}

impl Effect for Eq8Fx {
    fn set(&mut self, p: &[f32]) {
        let (old_count, old_routes) = (self.count, self.routes);
        for n in 0..8 {
            let o = n * 5;
            self.build(at(p, o, 0.0) >= 0.5, at(p, o + 1, 3.0), at(p, o + 2, 1000.0), at(p, o + 3, 0.0), at(p, o + 4, 1.0), n);
        }
        // Appended after the bands (indices 40+); older sets stop at 40 and
        // take today's sound: no output change, every band stereo.
        self.out_t = db(at(p, 40, 0.0));
        for n in 0..8 {
            self.routes[n] = at(p, 41 + n, 0.0).round().clamp(0.0, 4.0) as u8;
        }
        // Clear a band's frozen state when it switches on or changes route
        // (the Mid/Side states freeze the same way), so toggles don't thump.
        for n in 0..8 {
            if (old_count[n] == 0 && self.count[n] > 0) || old_routes[n] != self.routes[n] {
                for st in self.st.iter_mut() {
                    st[n] = [BqState::default(); 4];
                }
                self.stm[n] = [BqState::default(); 4];
                self.sts[n] = [BqState::default(); 4];
            }
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        // Per-band channel routing only reshapes a stereo pair; every other
        // channel count, and all-stereo routing, keep the plain per-channel
        // path below.
        let pair = self.ch == 2 && self.routes.iter().any(|&r| r != 0);
        for f in 0..frames(buf, self.ch) {
            self.out_g += (self.out_t - self.out_g) * 0.002;
            let g = self.out_g;
            if pair {
                let i = f * 2;
                let (mut l, mut r) = (buf[i], buf[i + 1]);
                for b in 0..8 {
                    if self.count[b] == 0 {
                        continue;
                    }
                    match self.routes[b] {
                        1 => {
                            l = run_sections(&mut self.st[0][b], &self.sections[b], self.count[b], l);
                        }
                        2 => {
                            r = run_sections(&mut self.st[1][b], &self.sections[b], self.count[b], r);
                        }
                        3 => {
                            let m = (l + r) * 0.5;
                            let s = (l - r) * 0.5;
                            let m = run_sections(&mut self.stm[b], &self.sections[b], self.count[b], m);
                            l = m + s;
                            r = m - s;
                        }
                        4 => {
                            let m = (l + r) * 0.5;
                            let s = (l - r) * 0.5;
                            let s = run_sections(&mut self.sts[b], &self.sections[b], self.count[b], s);
                            l = m + s;
                            r = m - s;
                        }
                        _ => {
                            l = run_sections(&mut self.st[0][b], &self.sections[b], self.count[b], l);
                            r = run_sections(&mut self.st[1][b], &self.sections[b], self.count[b], r);
                        }
                    }
                }
                buf[i] = l * g;
                buf[i + 1] = r * g;
            } else {
                for c in 0..self.ch {
                    let mut x = buf[f * self.ch + c];
                    let st = &mut self.st[c];
                    for b in 0..8 {
                        for s in 0..self.count[b] {
                            x = st[b][s].run(&self.sections[b][s], x);
                        }
                    }
                    buf[f * self.ch + c] = x * g;
                }
            }
        }
        self.tap.write(buf, self.ch);
    }

    fn tap(&self) -> Option<std::sync::Arc<etcher_fx::measure::Tap>> {
        Some(self.tap.clone())
    }
}

// ---------------------------------------------------------------- tube compressor

/// A smooth compressor with a soft knee and a gentle, lopsided tube colour.
struct TubeCompressor {
    rate: f32,
    ch: usize,
    thr: f32,
    ratio: f32,
    att: f32,
    rel: f32,
    warmth: f32,
    makeup: f32,
    mix: f32,
    env: f32,
    dc: Vec<DcBlock>,
    /// This block's sidechain sound and whether one was handed over. An empty
    /// sidechain (no source picked, or the source is gone) falls back to the
    /// effect's own sound; a silent one still counts, so nothing ducks.
    sc: Vec<f32>,
    sc_on: bool,
}

impl TubeCompressor {
    fn new(rate: f32, ch: usize) -> Self {
        Self { rate, ch, thr: -20.0, ratio: 3.0, att: 0.0, rel: 0.0, warmth: 0.0, makeup: 0.0, mix: 1.0, env: 0.0, dc: vec![DcBlock::default(); ch], sc: Vec::new(), sc_on: false }
    }

    /// Gain change in dB for a level in dB, with a 6 dB soft knee.
    fn curve(&self, lvl: f32) -> f32 {
        let knee = 6.0;
        let over = lvl - self.thr;
        let slope = 1.0 / self.ratio - 1.0;
        if 2.0 * over < -knee {
            0.0
        } else if 2.0 * over.abs() <= knee {
            slope * (over + knee / 2.0).powi(2) / (2.0 * knee)
        } else {
            slope * over
        }
    }
}

fn tube(x: f32, drive: f32) -> f32 {
    const BIAS: f32 = 0.2;
    // Normalised by the bias-point slope sech^2(drive*BIAS), so quiet sound
    // passes at unity at any drive: without it, Warmth turned the level down
    // (~-10 dB small-signal at full warmth) on top of colouring the sound.
    let bias = (drive * BIAS).tanh();
    ((drive * (x + BIAS)).tanh() - bias) / drive / (1.0 - bias * bias)
}

impl Effect for TubeCompressor {
    fn set(&mut self, p: &[f32]) {
        self.thr = at(p, 0, -20.0);
        self.ratio = at(p, 1, 3.0).max(1.0);
        self.att = coef(at(p, 2, 8.0), self.rate);
        self.rel = coef(at(p, 3, 150.0), self.rate);
        self.warmth = at(p, 4, 30.0) / 100.0;
        self.makeup = at(p, 5, 4.0);
        self.mix = at(p, 6, 100.0) / 100.0;
    }

    fn set_sidechain(&mut self, buf: &[f32]) {
        self.sc.clear();
        self.sc.extend_from_slice(buf);
        self.sc_on = !buf.is_empty();
    }

    fn process(&mut self, buf: &mut [f32]) {
        let drive = 1.0 + 5.0 * self.warmth;
        for f in 0..frames(buf, self.ch) {
            let own = frame_peak(buf, self.ch, f);
            let det = if self.sc_on && f * self.ch + self.ch <= self.sc.len() { frame_peak(&self.sc, self.ch, f) } else { own };
            let target = -self.curve(to_db(det));
            let k = if target > self.env { self.att } else { self.rel };
            self.env = target + (self.env - target) * k;
            let g = db(self.makeup - self.env);
            for c in 0..self.ch {
                let i = f * self.ch + c;
                let dry = buf[i];
                let y = dry * g;
                let warm = self.dc[c].run(tube(y, drive));
                let wet = y + (warm - y) * self.warmth;
                buf[i] = mixed(dry, wet, self.mix);
            }
        }
    }

    fn reduction(&self) -> f32 {
        self.env.max(0.0)
    }
}

// ---------------------------------------------------------------- de-esser

/// Splits off the top end and turns only that down when "s" sounds get loud.
/// The split is a matched pair (low and high halves stay in step), so turning
/// the top half down really takes it down instead of smearing it.
struct DeEsser {
    rate: f32,
    ch: usize,
    lp: Biquad,
    hp: Biquad,
    st: Vec<[BqState; 4]>,
    lo: Vec<f32>,
    hi: Vec<f32>,
    thr: f32,
    most: f32,
    det: f32,
    red: f32,
    det_rel: f32,
    att: f32,
    rel: f32,
}

impl DeEsser {
    fn new(rate: f32, ch: usize) -> Self {
        Self {
            rate,
            ch,
            lp: Biquad::default(),
            hp: Biquad::default(),
            st: vec![[BqState::default(); 4]; ch],
            lo: vec![0.0; ch],
            hi: vec![0.0; ch],
            thr: -30.0,
            most: 8.0,
            det: 0.0,
            red: 0.0,
            det_rel: coef(40.0, rate),
            att: coef(1.0, rate),
            rel: coef(80.0, rate),
        }
    }
}

impl Effect for DeEsser {
    fn set(&mut self, p: &[f32]) {
        self.lp = Biquad::lowpass(at(p, 0, 6500.0), 0.707, self.rate);
        self.hp = Biquad::highpass(at(p, 0, 6500.0), 0.707, self.rate);
        self.thr = at(p, 1, -32.0);
        self.most = at(p, 2, 8.0);
    }

    fn process(&mut self, buf: &mut [f32]) {
        for f in 0..frames(buf, self.ch) {
            let mut pk = 0f32;
            for c in 0..self.ch {
                let x = buf[f * self.ch + c];
                let (l, h) = {
                    let st = &mut self.st[c];
                    let l = st[0].run(&self.lp, x);
                    let l = st[1].run(&self.lp, l);
                    let h = st[2].run(&self.hp, x);
                    let h = st[3].run(&self.hp, h);
                    (l, h)
                };
                self.lo[c] = l;
                self.hi[c] = h;
                pk = pk.max(h.abs());
            }
            self.det = pk.max(self.det * self.det_rel);
            let target = ((to_db(self.det) - self.thr) * 0.75).clamp(0.0, self.most);
            let k = if target > self.red { self.att } else { self.rel };
            self.red = target + (self.red - target) * k;
            let g = db(-self.red);
            for c in 0..self.ch {
                buf[f * self.ch + c] = self.lo[c] + self.hi[c] * g;
            }
        }
    }

    fn reduction(&self) -> f32 {
        self.red
    }
}

// ---------------------------------------------------------------- noise gate

/// Opens above a level, waits, then closes a little lower so it never chatters.
struct Gate {
    rate: f32,
    ch: usize,
    open_at: f32,
    close_at: f32,
    att: f32,
    hold: usize,
    rel: f32,
    floor: f32,
    lvl: f32,
    lvl_rel: f32,
    open: bool,
    held: usize,
    g: f32,
    /// This block's sidechain sound and whether one was handed over (empty
    /// falls back to the gate's own sound, silent still counts).
    sc: Vec<f32>,
    sc_on: bool,
    /// Opens when quiet instead of loud (Live's Flip switch).
    flip: bool,
    /// Look-ahead, in frames: the sound waits in `delay` while the decision
    /// is made on the frame that has just arrived.
    look: usize,
    delay: Vec<f32>,
    pos: usize,
}

impl Gate {
    fn new(rate: f32, ch: usize) -> Self {
        Self {
            rate,
            ch,
            open_at: -50.0,
            close_at: -56.0,
            att: 0.0,
            hold: 0,
            rel: 0.0,
            floor: 0.0,
            lvl: 0.0,
            lvl_rel: coef(8.0, rate),
            open: false,
            held: 0,
            g: 0.0,
            sc: Vec::new(),
            sc_on: false,
            flip: false,
            look: 0,
            // Sized once for the catalogue's 10 ms maximum, so `set()` only
            // changes the window used (see below) and never zeroes the ring
            // while the knob is dragged.
            delay: vec![0.0; ((rate * 0.010) as usize + 1) * ch],
            pos: 0,
        }
    }
}

impl Effect for Gate {
    fn set(&mut self, p: &[f32]) {
        self.open_at = at(p, 0, -52.0);
        self.close_at = self.open_at - at(p, 1, 6.0);
        self.att = coef(at(p, 2, 1.0), self.rate);
        self.hold = (at(p, 3, 120.0) * 0.001 * self.rate) as usize;
        self.rel = coef(at(p, 4, 180.0), self.rate);
        let floor_db = at(p, 5, -90.0);
        self.floor = if floor_db <= -89.9 { 0.0 } else { db(floor_db) };
        // Look ahead and flip came after floor, so older sets keep their places.
        // The ring is pre-sized for the 10 ms maximum: a look change only
        // moves the window (and re-seats `pos`), preserving the sound in it
        // instead of inserting up to 10 ms of silence per drag step.
        let look = (at(p, 6, 0.0) * 0.001 * self.rate).round().max(0.0) as usize;
        let cap = self.delay.len() / self.ch.max(1);
        self.look = look.min(cap.saturating_sub(1));
        self.pos %= self.look + 1;
        self.flip = at(p, 7, 0.0) >= 0.5;
    }

    fn set_sidechain(&mut self, buf: &[f32]) {
        self.sc.clear();
        self.sc.extend_from_slice(buf);
        self.sc_on = !buf.is_empty();
    }

    fn process(&mut self, buf: &mut [f32]) {
        let ch = self.ch;
        let n = self.look + 1;
        for f in 0..frames(buf, ch) {
            let own = frame_peak(buf, ch, f);
            let det = if self.sc_on && f * ch + ch <= self.sc.len() { frame_peak(&self.sc, ch, f) } else { own };
            self.lvl = det.max(self.lvl * self.lvl_rel);
            let l = to_db(self.lvl);
            // Flip swaps the two comparisons: open while quiet, close while loud.
            if self.flip {
                if l < self.close_at {
                    self.open = true;
                    self.held = self.hold;
                } else if l > self.open_at {
                    if self.held > 0 {
                        self.held -= 1;
                    } else {
                        self.open = false;
                    }
                }
            } else if l > self.open_at {
                self.open = true;
                self.held = self.hold;
            } else if l < self.close_at {
                if self.held > 0 {
                    self.held -= 1;
                } else {
                    self.open = false;
                }
            }
            let target = if self.open { 1.0 } else { self.floor };
            let k = if target > self.g { self.att } else { self.rel };
            self.g = target + (self.g - target) * k;
            if self.delay.len() >= n * ch {
                // The sound waits `look` frames in the ring (0 is straight
                // through), so the decision lands that much early on it.
                let wr = self.pos * ch;
                let rd = ((self.pos + n - self.look) % n) * ch;
                for c in 0..ch {
                    let i = f * ch + c;
                    let x = buf[i];
                    self.delay[wr + c] = x;
                    buf[i] = self.delay[rd + c] * self.g;
                }
                self.pos = (self.pos + 1) % n;
            } else {
                for x in &mut buf[f * ch..f * ch + ch] {
                    *x *= self.g;
                }
            }
        }
    }

    fn reduction(&self) -> f32 {
        to_db(1.0 / self.g.max(1e-5)).min(90.0)
    }

    fn latency_samples(&self) -> u32 {
        self.look as u32
    }
}

// ---------------------------------------------------------------- limiter

/// Looks a few milliseconds ahead so no peak ever passes the ceiling.
struct Limiter {
    rate: f32,
    ch: usize,
    push: f32,
    ceil: f32,
    look: usize,
    rel: f32,
    rel_ms: f32,
    auto: bool,
    delay: Vec<f32>,
    pos: usize,
    mins: std::collections::VecDeque<(u64, f32)>,
    n: u64,
    g: f32,
    /// Attack ramp: the gain drop to `att_to`, spread over the look-ahead
    /// frames, so a peak is met by a ramp instead of a one-frame step.
    att_from: f32,
    att_to: f32,
    att_left: u32,
    att_total: u32,
}

impl Limiter {
    fn new(rate: f32, ch: usize) -> Self {
        Self {
            rate,
            ch,
            push: 1.0,
            ceil: db(-1.0),
            look: 0,
            rel: 0.0,
            rel_ms: 80.0,
            auto: false,
            // Sized once for the catalogue's 10 ms maximum, so `set()` only
            // changes the window used and never zeroes the ring (or the gain
            // protection) while the knob is dragged.
            delay: vec![0.0; ((rate * 0.010) as usize + 1) * ch],
            pos: 0,
            mins: Default::default(),
            n: 0,
            g: 1.0,
            att_from: 1.0,
            att_to: 1.0,
            att_left: 0,
            att_total: 1,
        }
    }
}

impl Effect for Limiter {
    fn set(&mut self, p: &[f32]) {
        // Missing appended settings (older saves) take today's defaults.
        self.push = db(at(p, 0, 0.0));
        self.ceil = db(at(p, 1, -1.0));
        // The ring is pre-sized for the 10 ms maximum: a look change only
        // moves the window, keeping the sound in the ring, the peak window
        // and the gain (and so the ceiling protection) intact while dragging.
        let look = (at(p, 2, 2.0) * 0.001 * self.rate).round().max(0.0) as usize;
        let cap = self.delay.len() / self.ch.max(1);
        self.look = look.min(cap.saturating_sub(1));
        self.pos %= self.look + 1;
        self.rel_ms = at(p, 3, 80.0);
        self.rel = coef(self.rel_ms, self.rate);
        self.auto = at(p, 4, 0.0) >= 0.5;
    }

    fn process(&mut self, buf: &mut [f32]) {
        let w = self.look as u64 + 1;
        for f in 0..frames(buf, self.ch) {
            let mut pk = 0f32;
            for c in 0..self.ch {
                let x = buf[f * self.ch + c] * self.push;
                buf[f * self.ch + c] = x;
                pk = pk.max(x.abs());
            }
            // The gain each incoming frame needs, and the smallest one in the window.
            let t = if pk > self.ceil { self.ceil / pk } else { 1.0 };
            while self.mins.back().is_some_and(|&(_, v)| v >= t) {
                self.mins.pop_back();
            }
            self.mins.push_back((self.n, t));
            while self.mins.front().is_some_and(|&(i, _)| i + w <= self.n) {
                self.mins.pop_front();
            }
            self.n += 1;
            let wmin = self.mins.front().map(|m| m.1).unwrap_or(1.0);
            // Auto release: the deeper the cut still showing in the gain, the
            // longer the effective release (Release knob x (1 + 0.25 x cut in
            // dB), floored at the knob and capped at 1000 ms), so a hard hit
            // settles without bouncing and a shallow one lets go quickly. It
            // only ever lengthens the release, so the gain never recovers
            // faster than the fixed path, which already respects the ceiling
            // (the attack ramp below, plus the hard clamp on the way out).
            let rel = if self.auto {
                let cut_db = to_db(1.0 / self.g.max(1e-5));
                let lo = self.rel_ms.max(1.0);
                let eff = (self.rel_ms * (1.0 + 0.25 * cut_db)).clamp(lo, 1000.0f32.max(lo));
                coef(eff, self.rate)
            } else {
                self.rel
            };
            // Attack: ramp down to the window minimum across the look-ahead
            // frames, completing by the time the peak itself emerges (the
            // hard clamp below stays the guarantee if a deeper peak arrives
            // mid-ramp). Release below keeps its one-pole smoothing.
            if wmin < self.g {
                if self.att_left == 0 || wmin < self.att_to {
                    self.att_from = self.g;
                    self.att_to = wmin;
                    self.att_total = (self.look + 1).max(1) as u32;
                    self.att_left = self.att_total;
                }
                self.att_left -= 1;
                let done = 1.0 - self.att_left as f32 / self.att_total as f32;
                self.g = self.att_from + (self.att_to - self.att_from) * done;
            } else {
                self.att_left = 0;
                self.g = wmin + (self.g - wmin) * rel;
            }
            for c in 0..self.ch {
                let i = f * self.ch + c;
                let d = self.pos * self.ch + c;
                let out = self.delay[d];
                self.delay[d] = buf[i];
                buf[i] = (out * self.g).clamp(-self.ceil, self.ceil);
            }
            self.pos = (self.pos + 1) % (self.look + 1);
        }
    }

    fn reduction(&self) -> f32 {
        to_db(1.0 / self.g.max(1e-5))
    }

    fn latency_samples(&self) -> u32 {
        // The ring holds look + 1 frames and reads a slot back before
        // overwriting it, so the lag is look + 1 (pinned by impulse tests).
        (self.look + 1) as u32
    }
}

// ---------------------------------------------------------------- volume

/// Live's Utility. Level and balance keep their old places, so older sets
/// still load; the rest came after.
struct Volume {
    rate: f32,
    ch: usize,
    gain: f32,
    bal: f32,
    g: Vec<f32>,
    target: Vec<f32>,
    k: f32,
    flip: [f32; 2],
    /// 0 both, 1 left only, 2 right only, 3 swap.
    chan: u8,
    width: f32,
    mono: bool,
    bass: bool,
    bass_hz: f32,
    lo: Biquad,
    hi: Biquad,
    /// Two stages each of low and high, per side, for a flat crossover.
    st: [[BqState; 4]; 2],
    dc_on: bool,
    dc: [DcBlock; 2],
}

impl Volume {
    fn new(rate: f32, ch: usize) -> Self {
        let mut v = Self {
            rate,
            ch,
            gain: 1.0,
            bal: 0.0,
            g: vec![1.0; ch],
            target: vec![1.0; ch],
            k: coef(10.0, rate),
            flip: [1.0; 2],
            chan: 0,
            width: 1.0,
            mono: false,
            bass: false,
            bass_hz: 0.0,
            lo: Biquad::default(),
            hi: Biquad::default(),
            st: [[BqState::default(); 4]; 2],
            dc_on: false,
            dc: [DcBlock::default(); 2],
        };
        v.cross(120.0);
        v
    }

    fn cross(&mut self, hz: f32) {
        if (hz - self.bass_hz).abs() > 0.01 {
            self.bass_hz = hz;
            self.lo = Biquad::lowpass(hz, std::f32::consts::FRAC_1_SQRT_2, self.rate);
            self.hi = Biquad::highpass(hz, std::f32::consts::FRAC_1_SQRT_2, self.rate);
        }
    }
}

impl Effect for Volume {
    fn set(&mut self, p: &[f32]) {
        let mute = at(p, 2, 0.0) >= 0.5;
        let gain_db = at(p, 0, 0.0);
        self.gain = if mute || gain_db <= -59.9 { 0.0 } else { db(gain_db) };
        self.bal = at(p, 1, 0.0) / 100.0;
        for c in 0..self.ch {
            let side = if self.ch == 2 {
                if c == 0 { (1.0 - self.bal).min(1.0) } else { (1.0 + self.bal).min(1.0) }
            } else {
                1.0
            };
            self.target[c] = self.gain * side;
        }
        self.flip = [if at(p, 3, 0.0) >= 0.5 { -1.0 } else { 1.0 }, if at(p, 4, 0.0) >= 0.5 { -1.0 } else { 1.0 }];
        self.chan = at(p, 5, 0.0).round().clamp(0.0, 3.0) as u8;
        self.width = at(p, 6, 100.0).clamp(0.0, 200.0) / 100.0;
        self.mono = at(p, 7, 0.0) >= 0.5;
        let bass = at(p, 8, 0.0) >= 0.5;
        if bass && !self.bass {
            self.st = [[BqState::default(); 4]; 2];
        }
        self.bass = bass;
        self.cross(at(p, 9, 120.0).clamp(50.0, 500.0));
        self.dc_on = at(p, 10, 0.0) >= 0.5;
    }

    fn process(&mut self, buf: &mut [f32]) {
        let st = self.ch == 2;
        for f in 0..frames(buf, self.ch) {
            let i = f * self.ch;
            if st {
                let (mut l, mut r) = (buf[i] * self.flip[0], buf[i + 1] * self.flip[1]);
                match self.chan {
                    1 => r = l,
                    2 => l = r,
                    3 => std::mem::swap(&mut l, &mut r),
                    _ => {}
                }
                let w = if self.mono { 0.0 } else { self.width };
                if w != 1.0 {
                    let (m, s) = ((l + r) * 0.5, (l - r) * 0.5 * w);
                    l = m + s;
                    r = m - s;
                }
                if self.bass {
                    let [a, b] = &mut self.st;
                    let ll = a[0].run(&self.lo, l);
                    let ll = a[1].run(&self.lo, ll);
                    let lr = b[0].run(&self.lo, r);
                    let lr = b[1].run(&self.lo, lr);
                    let hl = a[2].run(&self.hi, l);
                    let hl = a[3].run(&self.hi, hl);
                    let hr = b[2].run(&self.hi, r);
                    let hr = b[3].run(&self.hi, hr);
                    let m = (ll + lr) * 0.5;
                    l = hl + m;
                    r = hr + m;
                }
                if self.dc_on {
                    l = self.dc[0].run(l);
                    r = self.dc[1].run(r);
                }
                buf[i] = l;
                buf[i + 1] = r;
            } else {
                for c in 0..self.ch {
                    let mut x = buf[i + c] * self.flip[c.min(1)];
                    if self.dc_on && c < 2 {
                        x = self.dc[c].run(x);
                    }
                    buf[i + c] = x;
                }
            }
            for c in 0..self.ch {
                self.g[c] = self.target[c] + (self.g[c] - self.target[c]) * self.k;
                buf[i + c] *= self.g[c];
            }
        }
    }
}

// ---------------------------------------------------------------- pitch shift

/// Two overlapping read heads sliding through a short delay: the voice goes up
/// or down without changing speed.
struct Pitch {
    rate: f32,
    ch: usize,
    buf: Vec<f32>,
    len: usize,
    wp: usize,
    phase: f32,
    step: f32,
    win: f32,
    mix: f32,
    on: bool,
}

impl Pitch {
    fn new(rate: f32, ch: usize) -> Self {
        // 1.2 s of history so the longest window Live's Shifter keeps (500 ms) fits.
        let len = ((rate * 1.2) as usize).next_power_of_two();
        Self { rate, ch, buf: vec![0.0; len * ch], len, wp: 0, phase: 0.0, step: 0.0, win: 1.0, mix: 1.0, on: false }
    }

    fn read(&self, c: usize, delay: f32) -> f32 {
        let pos = self.wp as f32 - delay - 2.0;
        let pos = pos.rem_euclid(self.len as f32);
        let i = pos.floor() as usize;
        let t = pos - i as f32;
        let a = self.buf[(i % self.len) * self.ch + c];
        let b = self.buf[((i + 1) % self.len) * self.ch + c];
        a + (b - a) * t
    }
}

impl Effect for Pitch {
    fn set(&mut self, p: &[f32]) {
        let st = at(p, 0, 0.0);
        let ratio = 2f32.powf(st / 12.0);
        self.win = (at(p, 1, 50.0) * 0.001 * self.rate).clamp(64.0, self.len as f32 * 0.45);
        self.step = (1.0 - ratio) / self.win;
        self.mix = at(p, 2, 100.0) / 100.0;
        self.on = st.abs() >= 0.01;
    }

    fn process(&mut self, buf: &mut [f32]) {
        for f in 0..frames(buf, self.ch) {
            for c in 0..self.ch {
                self.buf[self.wp * self.ch + c] = buf[f * self.ch + c];
            }
            if self.on {
                let p1 = self.phase;
                let p2 = (self.phase + 0.5).fract();
                let g1 = 0.5 - 0.5 * (2.0 * PI * p1).cos();
                let g2 = 0.5 - 0.5 * (2.0 * PI * p2).cos();
                for c in 0..self.ch {
                    let wet = self.read(c, p1 * self.win) * g1 + self.read(c, p2 * self.win) * g2;
                    let i = f * self.ch + c;
                    buf[i] = mixed(buf[i], wet, self.mix);
                }
                self.phase = (self.phase + self.step).rem_euclid(1.0);
            }
            self.wp = (self.wp + 1) % self.len;
        }
    }
}

// ---------------------------------------------------------------- lo-fi codec

/// A cheap voice codec: narrow band, low sample rate, few bits, lost packets.
struct Lofi {
    rate: f32,
    ch: usize,
    pre: Biquad,
    post: Biquad,
    st: Vec<[BqState; 2]>,
    held: Vec<f32>,
    acc: f32,
    step: f32,
    q: f32,
    drop_chance: f32,
    block: usize,
    left: usize,
    lost: bool,
    fade: f32,
    noise: Noise,
    mix: f32,
}

impl Lofi {
    fn new(rate: f32, ch: usize) -> Self {
        Self {
            rate,
            ch,
            pre: Biquad::default(),
            post: Biquad::default(),
            st: vec![[BqState::default(); 2]; ch],
            held: vec![0.0; ch],
            acc: 1.0,
            step: 1.0,
            q: 128.0,
            drop_chance: 0.0,
            block: (rate * 0.02) as usize,
            left: 0,
            lost: false,
            fade: 1.0,
            noise: Noise(0x2545_F491),
            mix: 1.0,
        }
    }
}

impl Effect for Lofi {
    fn set(&mut self, p: &[f32]) {
        let r = at(p, 0, 8000.0).min(self.rate);
        self.pre = Biquad::lowpass(r * 0.45, 0.707, self.rate);
        self.post = Biquad::lowpass(r * 0.45, 0.707, self.rate);
        self.step = r / self.rate;
        self.q = 2f32.powf(at(p, 1, 8.0) - 1.0);
        self.drop_chance = at(p, 2, 0.0) / 100.0;
        self.mix = at(p, 3, 100.0) / 100.0;
    }

    fn process(&mut self, buf: &mut [f32]) {
        let fade_k = 1.0 / (self.rate * 0.002);
        for f in 0..frames(buf, self.ch) {
            if self.left == 0 {
                self.left = self.block.max(1);
                self.lost = self.drop_chance > 0.0 && (self.noise.next() * 0.5 + 0.5) < self.drop_chance;
            }
            self.left -= 1;
            let target = if self.lost { 0.0 } else { 1.0 };
            self.fade += (target - self.fade).clamp(-fade_k, fade_k);
            self.acc += self.step;
            let take = self.acc >= 1.0;
            if take {
                self.acc -= 1.0;
            }
            for c in 0..self.ch {
                let i = f * self.ch + c;
                let dry = buf[i];
                let x = self.st[c][0].run(&self.pre, dry);
                if take {
                    self.held[c] = (x * self.q).round() / self.q;
                }
                let y = self.st[c][1].run(&self.post, self.held[c]) * self.fade;
                buf[i] = mixed(dry, y, self.mix);
            }
        }
    }
}

// ---------------------------------------------------------------- bitcrusher

struct Bitcrush {
    ch: usize,
    q: f32,
    every: usize,
    count: usize,
    held: Vec<f32>,
    mix: f32,
}

impl Bitcrush {
    fn new(ch: usize) -> Self {
        Self { ch, q: 32.0, every: 1, count: 0, held: vec![0.0; ch], mix: 1.0 }
    }
}

impl Effect for Bitcrush {
    fn set(&mut self, p: &[f32]) {
        self.q = 2f32.powf(at(p, 0, 6.0) - 1.0).max(0.5);
        self.every = at(p, 1, 4.0).round().max(1.0) as usize;
        self.mix = at(p, 2, 100.0) / 100.0;
    }

    fn process(&mut self, buf: &mut [f32]) {
        for f in 0..frames(buf, self.ch) {
            let take = self.count == 0;
            self.count = (self.count + 1) % self.every;
            for c in 0..self.ch {
                let i = f * self.ch + c;
                if take {
                    self.held[c] = ((buf[i] * self.q).round() / self.q).clamp(-1.0, 1.0);
                }
                buf[i] = mixed(buf[i], self.held[c], self.mix);
            }
        }
    }
}

// ---------------------------------------------------------------- reverb

struct Comb {
    buf: Vec<f32>,
    i: usize,
    store: f32,
}

impl Comb {
    fn new(n: usize) -> Self {
        Self { buf: vec![0.0; n.max(1)], i: 0, store: 0.0 }
    }

    #[inline]
    fn run(&mut self, x: f32, fb: f32, damp: f32) -> f32 {
        let out = self.buf[self.i];
        self.store = out * (1.0 - damp) + self.store * damp;
        self.buf[self.i] = x + self.store * fb;
        self.i = (self.i + 1) % self.buf.len();
        out
    }
}

struct Allpass {
    buf: Vec<f32>,
    i: usize,
}

impl Allpass {
    fn new(n: usize) -> Self {
        Self { buf: vec![0.0; n.max(1)], i: 0 }
    }

    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let b = self.buf[self.i];
        self.buf[self.i] = x + b * 0.5;
        self.i = (self.i + 1) % self.buf.len();
        b - x
    }
}

/// A room built from eight echoing lines per side; "freeze" holds the tail forever.
struct Reverb {
    rate: f32,
    ch: usize,
    combs: [Vec<Comb>; 2],
    aps: [Vec<Allpass>; 2],
    pre: Vec<f32>,
    pre_len: usize,
    pre_i: usize,
    fb: f32,
    damp: f32,
    width: f32,
    mix: f32,
    freeze: bool,
    /// Input filters before the tank (appended settings; off at the defaults,
    /// so the tank hears the plain sound exactly as before). The tank input
    /// is mono, so one pair of filter memories serves both cuts.
    in_hp: Biquad,
    in_lp: Biquad,
    in_hp_on: bool,
    in_lp_on: bool,
    in_st: [BqState; 2],
    /// The tank holds sound that switching off should drop.
    dirty: bool,
}

impl Reverb {
    fn new(rate: f32, ch: usize) -> Self {
        const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
        const APS: [usize; 4] = [556, 441, 341, 225];
        let s = rate / 44_100.0;
        let side = |spread: usize| {
            (
                COMBS.iter().map(|&n| Comb::new(((n + spread) as f32 * s) as usize)).collect::<Vec<_>>(),
                APS.iter().map(|&n| Allpass::new(((n + spread) as f32 * s) as usize)).collect::<Vec<_>>(),
            )
        };
        let (c0, a0) = side(0);
        let (c1, a1) = side(23);
        Self {
            rate,
            ch,
            combs: [c0, c1],
            aps: [a0, a1],
            pre: vec![0.0; (rate * 0.26) as usize + 1],
            pre_len: 1,
            pre_i: 0,
            fb: 0.84,
            damp: 0.2,
            width: 1.0,
            mix: 0.25,
            freeze: false,
            in_hp: Biquad::default(),
            in_lp: Biquad::default(),
            in_hp_on: false,
            in_lp_on: false,
            in_st: [BqState::default(); 2],
            dirty: false,
        }
    }
}

impl Effect for Reverb {
    fn set(&mut self, p: &[f32]) {
        // Missing appended settings (older saves) take today's defaults:
        // input filters off, decay at the reference length below.
        self.freeze = at(p, 5, 0.0) >= 0.5;
        // Decay in seconds, mapped onto the feedback Room size already sets.
        // One trip round every comb averages 1378 samples at 44.1 kHz
        // (31.2 ms), and the level falls by 60 dB after t / -ln(fb) trips, so
        // a tail of `secs` seconds needs fb = exp(-ln(1000) * trip / secs).
        // The appended Decay knob scales the size feedback by that fb over
        // the fb for its own default (1.5 s): at the default it multiplies by
        // exactly 1, so today's sound is unchanged at every Room size, and
        // knob and room still do their own jobs. (Damping shortens the top
        // end sooner, so the seconds are exact for the lows at middle
        // damping, as with any single-number decay.)
        let trip = 1378.0f32 / 44_100.0;
        let fb_for = |secs: f32| (-6.907_755f32 * trip / secs.max(0.05)).exp();
        let decay_ratio = fb_for(at(p, 8, 1.5)) / fb_for(1.5);
        self.fb = ((0.7 + at(p, 0, 60.0) / 100.0 * 0.28) * decay_ratio).clamp(0.05, 0.99);
        if self.freeze {
            self.fb = 1.0;
        }
        self.damp = if self.freeze { 0.0 } else { at(p, 1, 50.0) / 100.0 * 0.4 };
        self.pre_len = ((at(p, 2, 20.0) * 0.001 * self.rate) as usize).clamp(1, self.pre.len());
        self.width = at(p, 3, 100.0) / 100.0;
        self.mix = at(p, 4, 25.0) / 100.0;
        // 20 Hz / 20 kHz are off (as on the Equaliser's cuts); off means the
        // filter does not run at all, so the defaults pass bit-identical.
        let lo = at(p, 6, 20.0);
        self.in_hp_on = lo > 20.5;
        self.in_hp = Biquad::highpass(lo, 0.707, self.rate);
        let hi = at(p, 7, 20_000.0);
        self.in_lp_on = hi < 19_990.0;
        self.in_lp = Biquad::lowpass(hi, 0.707, self.rate);
    }

    /// Switched off, the tail stops like Live's, so switching back on starts
    /// clean instead of replaying an old frozen tail.
    fn listen(&mut self, _buf: &[f32]) {
        if !self.dirty {
            return;
        }
        for s in 0..2 {
            for c in self.combs[s].iter_mut() {
                c.buf.fill(0.0);
                c.store = 0.0;
            }
            for a in self.aps[s].iter_mut() {
                a.buf.fill(0.0);
            }
        }
        self.pre.fill(0.0);
        self.in_st = [BqState::default(); 2];
        self.dirty = false;
    }

    fn process(&mut self, buf: &mut [f32]) {
        self.dirty = true;
        let w1 = self.width / 2.0 + 0.5;
        let w2 = (1.0 - self.width) / 2.0;
        let gain_in = if self.freeze { 0.0 } else { 0.015 };
        for f in 0..frames(buf, self.ch) {
            let fr = &mut buf[f * self.ch..f * self.ch + self.ch];
            let mut mono = fr.iter().sum::<f32>() / self.ch as f32;
            if self.in_hp_on {
                mono = self.in_st[0].run(&self.in_hp, mono);
            }
            if self.in_lp_on {
                mono = self.in_st[1].run(&self.in_lp, mono);
            }
            self.pre[self.pre_i] = mono;
            let read = (self.pre_i + self.pre.len() - self.pre_len + 1) % self.pre.len();
            let x = self.pre[read] * gain_in * 2.0;
            self.pre_i = (self.pre_i + 1) % self.pre.len();
            let mut out = [0f32; 2];
            for s in 0..2 {
                let mut acc = 0.0;
                for c in self.combs[s].iter_mut() {
                    acc += c.run(x, self.fb, self.damp);
                }
                for a in self.aps[s].iter_mut() {
                    acc = a.run(acc);
                }
                out[s] = acc * 3.0;
            }
            let l = out[0] * w1 + out[1] * w2;
            let r = out[1] * w1 + out[0] * w2;
            match self.ch {
                1 => fr[0] = mixed(fr[0], (l + r) * 0.5, self.mix),
                _ => {
                    fr[0] = mixed(fr[0], l, self.mix);
                    fr[1] = mixed(fr[1], r, self.mix);
                    for x in fr.iter_mut().skip(2) {
                        *x = mixed(*x, (l + r) * 0.5, self.mix);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- phone call

struct Phone {
    rate: f32,
    ch: usize,
    hp: Biquad,
    lp: Biquad,
    st: Vec<[BqState; 4]>,
    drive: f32,
    noise_amt: f32,
    noise: Noise,
    mix: f32,
}

impl Phone {
    fn new(rate: f32, ch: usize) -> Self {
        Self { rate, ch, hp: Biquad::default(), lp: Biquad::default(), st: vec![[BqState::default(); 4]; ch], drive: 1.0, noise_amt: 0.0, noise: Noise(0x9E37_79B9), mix: 1.0 }
    }
}

impl Effect for Phone {
    fn set(&mut self, p: &[f32]) {
        let lo = at(p, 0, 400.0);
        let (lo, hi) = (lo, at(p, 1, 3200.0).max(lo + 200.0));
        self.hp = Biquad::highpass(lo, 0.707, self.rate);
        self.lp = Biquad::lowpass(hi, 0.707, self.rate);
        self.drive = 1.0 + at(p, 2, 30.0) / 100.0 * 8.0;
        self.noise_amt = at(p, 3, 10.0) / 100.0 * 0.03;
        self.mix = at(p, 4, 100.0) / 100.0;
    }

    fn process(&mut self, buf: &mut [f32]) {
        let norm = self.drive.tanh();
        for f in 0..frames(buf, self.ch) {
            let n = self.noise.next() * self.noise_amt;
            for c in 0..self.ch {
                let i = f * self.ch + c;
                let s = &mut self.st[c];
                let mut x = s[0].run(&self.hp, buf[i]);
                x = s[1].run(&self.hp, x);
                x = s[2].run(&self.lp, x);
                x = s[3].run(&self.lp, x);
                let y = (x * self.drive).tanh() / norm + n;
                buf[i] = mixed(buf[i], y, self.mix);
            }
        }
    }
}

// ---------------------------------------------------------------- censor

/// A steady sine bleep blended over the voice. It fades in over a few
/// milliseconds when it starts so a held key never clicks.
struct Censor {
    ch: usize,
    rate: f32,
    phase: f32,
    step: f32,
    level: f32,
    mix: f32,
    cur: f32,
    k: f32,
}

impl Censor {
    fn new(rate: f32, ch: usize) -> Self {
        Self { ch, rate, phase: 0.0, step: 0.0, level: 0.5, mix: 0.42, cur: 0.0, k: coef(5.0, rate) }
    }
}

impl Effect for Censor {
    fn set(&mut self, p: &[f32]) {
        self.step = std::f32::consts::TAU * at(p, 0, 1000.0) / self.rate;
        self.level = db(at(p, 1, -6.0));
        self.mix = at(p, 2, 42.0) / 100.0;
    }

    fn process(&mut self, buf: &mut [f32]) {
        for f in 0..frames(buf, self.ch) {
            self.cur = self.mix + (self.cur - self.mix) * self.k;
            let tone = self.phase.sin() * self.level;
            self.phase += self.step;
            if self.phase >= std::f32::consts::TAU {
                self.phase -= std::f32::consts::TAU;
            }
            for c in 0..self.ch {
                let i = f * self.ch + c;
                buf[i] = buf[i] * (1.0 - self.cur) + tone * self.cur;
            }
        }
    }
}

// ---------------------------------------------------------------- tape stop

/// Slows the voice to a halt like a tape machine losing power, then spins back.
struct TapeStop {
    rate: f32,
    ch: usize,
    buf: Vec<f32>,
    len: usize,
    /// Write counter, unwrapped: ring slots come from it modulo `len`, and
    /// the read position `rp` is unwrapped against the same counter, so a
    /// stop held past one ring length (6 s) compares like with like instead
    /// of parking the read head on a slot written a ring ago.
    wp: i64,
    rp: f64,
    speed: f32,
    stop: bool,
    down: f32,
    up: f32,
    xfade: f32,
}

impl TapeStop {
    fn new(rate: f32, ch: usize) -> Self {
        let len = (rate * 6.0) as usize;
        Self { rate, ch, buf: vec![0.0; len * ch], len, wp: 0, rp: 0.0, speed: 1.0, stop: false, down: 0.001, up: 0.001, xfade: 0.0 }
    }

    fn slot(&self) -> usize {
        self.wp.rem_euclid(self.len as i64) as usize
    }

    /// After ~12 hours at 48 kHz, shift both counters down by whole rings:
    /// the lag and the fractional read position are unchanged, and `rp`
    /// stays small enough for exact fractional steps.
    fn rebase(&mut self) {
        if self.len > 0 && self.wp >= (1 << 31) {
            let shift = (self.wp / self.len as i64) * self.len as i64;
            self.wp -= shift;
            self.rp -= shift as f64;
        }
    }

    fn read(&self, c: usize) -> f32 {
        let p = self.rp.rem_euclid(self.len as f64);
        let i = p.floor() as usize;
        let t = (p - i as f64) as f32;
        let a = self.buf[(i % self.len) * self.ch + c];
        let b = self.buf[((i + 1) % self.len) * self.ch + c];
        a + (b - a) * t
    }
}

impl Effect for TapeStop {
    fn set(&mut self, p: &[f32]) {
        self.stop = at(p, 0, 0.0) >= 0.5;
        self.down = 1.0 / (at(p, 1, 800.0) * 0.001 * self.rate).max(1.0);
        self.up = 1.0 / (at(p, 2, 300.0) * 0.001 * self.rate).max(1.0);
    }

    /// Keeps the tape rolling while switched off, so a stop pressed the
    /// moment it comes back on slows down what was just playing.
    fn listen(&mut self, buf: &[f32]) {
        for fr in buf.chunks_exact(self.ch) {
            let w = self.slot() * self.ch;
            self.buf[w..w + self.ch].copy_from_slice(fr);
            self.wp += 1;
        }
        self.rebase();
        self.rp = self.wp as f64;
        self.speed = 1.0;
        self.xfade = 0.0;
    }

    fn process(&mut self, buf: &mut [f32]) {
        let xk = 1.0 / (self.rate * 0.01);
        for f in 0..frames(buf, self.ch) {
            let base = self.slot() * self.ch;
            for c in 0..self.ch {
                self.buf[base + c] = buf[f * self.ch + c];
            }
            let lag = self.wp as f64 - self.rp;
            let live = !self.stop && self.speed >= 1.0 && lag <= 1.0 && self.xfade <= 0.0;
            if live {
                self.rp = self.wp as f64;
            } else {
                if self.stop {
                    self.speed = (self.speed - self.down).max(0.0);
                    self.xfade = 0.0;
                } else if self.speed < 1.0 {
                    self.speed = (self.speed + self.up).min(1.0);
                } else if self.xfade <= 0.0 {
                    self.xfade = 1.0;
                }
                let amp = self.speed.sqrt();
                for c in 0..self.ch {
                    let i = f * self.ch + c;
                    let tape = self.read(c) * amp;
                    buf[i] = if self.xfade > 0.0 { mixed(buf[i], tape, self.xfade) } else { tape };
                }
                self.rp += self.speed as f64;
                if self.xfade > 0.0 {
                    self.xfade -= xk;
                    if self.xfade <= 0.0 {
                        self.xfade = 0.0;
                        self.rp = self.wp as f64;
                    }
                }
                let max_lag = (self.len - 2) as f64;
                if self.wp as f64 - self.rp > max_lag {
                    self.rp = self.wp as f64 - max_lag;
                }
            }
            self.wp += 1;
            self.rebase();
        }
    }
}

// ---------------------------------------------------------------- beat repeat

/// Catches the last slice of sound and loops it while "repeat" is on, like
/// Live's Beat Repeat played from a button. It always remembers the last
/// 2.5 s (even while switched off), so a press repeats at once. Each press
/// takes a fresh slice; Pitch, Pitch decay, Filter, Variation, Chance and
/// Gate shape the repeats.
struct Repeat {
    rate: f32,
    ch: usize,
    /// The last 2.5 s of plain sound, always written.
    ring: Vec<f32>,
    len: usize,
    wp: usize,
    /// The slice caught at the press; repeats read only from here.
    held: Vec<f32>,
    hn: usize,
    on: bool,
    was_on: bool,
    looping: bool,
    slice: usize,
    /// This repeat's length (Variation can make it a half, quarter or eighth).
    cur: usize,
    at: usize,
    /// How many repeats have played since the press.
    k: u32,
    played: usize,
    gain: f32,
    fade_db: f32,
    mix: f32,
    blend: f32,
    pitch: f32,
    pitch_decay: f32,
    lp_a: f32,
    lp_on: bool,
    lp: Vec<f32>,
    variation: f32,
    chance: f32,
    gate: usize,
    rng: u32,
}

impl Repeat {
    fn new(rate: f32, ch: usize) -> Self {
        let len = (rate * REPEAT_HISTORY_MS.load(Ordering::Relaxed) as f32 / 1000.0) as usize;
        Self {
            rate,
            ch,
            ring: vec![0.0; len * ch],
            len,
            wp: 0,
            // The whole ring, not half of it: synced slices (1 bar and up)
            // are longer than half the history at ordinary tempos.
            held: vec![0.0; len * ch],
            hn: 1,
            on: false,
            was_on: false,
            looping: false,
            slice: 1,
            cur: 1,
            at: 0,
            k: 0,
            played: 0,
            gain: 1.0,
            fade_db: 0.0,
            mix: 1.0,
            blend: 0.0,
            pitch: 0.0,
            pitch_decay: 0.0,
            lp_a: 1.0,
            lp_on: false,
            lp: vec![0.0; ch],
            variation: 0.0,
            chance: 1.0,
            gate: 0,
            rng: 0x9E37_79B9,
        }
    }

    fn rand(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }

    fn write(&mut self, frame: &[f32]) {
        let at = self.wp * self.ch;
        self.ring[at..at + self.ch].copy_from_slice(frame);
        self.wp = (self.wp + 1) % self.len;
    }

    /// This repeat's length: the whole slice, or with Variation a random
    /// half, quarter or eighth of it.
    fn next_len(&mut self) -> usize {
        if self.variation > 0.0 && self.rand() < self.variation {
            let div = [2usize, 4, 8][((self.rand() * 3.0) as usize).min(2)];
            (self.hn / div).max(16)
        } else {
            self.hn
        }
    }

    /// Copy the last `slice` of the ring into `held` and start repeating it.
    fn grab(&mut self) {
        self.hn = self.slice.min(self.held.len() / self.ch).max(1);
        let start = (self.wp + self.len - self.hn) % self.len;
        for i in 0..self.hn {
            let r = ((start + i) % self.len) * self.ch;
            self.held[i * self.ch..(i + 1) * self.ch].copy_from_slice(&self.ring[r..r + self.ch]);
        }
        self.looping = true;
        self.at = 0;
        self.k = 0;
        self.played = 0;
        self.gain = 1.0;
        self.cur = self.hn;
        self.lp.iter_mut().for_each(|x| *x = 0.0);
    }
}

impl Effect for Repeat {
    fn set(&mut self, p: &[f32]) {
        self.on = at(p, 0, 0.0) >= 0.5;
        // Synced, the slice follows the tempo and Interval (params 10, 11,
        // appended after Gate), clamped to the history ring length; off,
        // Slice length exactly as before. The held slice is sized for the
        // whole ring, so the frame clamp is the ring length itself.
        let ring_ms = self.len as f32 * 1000.0 / self.rate;
        let slice_ms = repeat_slice_ms(at(p, 10, 0.0) >= 0.5, at(p, 11, 3.0).max(0.0) as usize, at(p, 1, 250.0), tempo_bpm(), ring_ms);
        self.slice = ((slice_ms * 0.001 * self.rate) as usize).clamp(16, self.len);
        self.fade_db = at(p, 2, 1.5);
        self.mix = at(p, 3, 100.0) / 100.0;
        self.pitch = at(p, 4, 0.0).clamp(-36.0, 0.0);
        self.pitch_decay = at(p, 5, 0.0).clamp(0.0, 12.0);
        let hz = at(p, 6, 20_000.0);
        self.lp_on = hz < 19_999.0;
        self.lp_a = 1.0 - (-2.0 * PI * hz.clamp(20.0, 20_000.0) / self.rate).exp();
        self.variation = (at(p, 7, 0.0) / 100.0).clamp(0.0, 1.0);
        self.chance = (at(p, 8, 100.0) / 100.0).clamp(0.0, 1.0);
        self.gate = (at(p, 9, 0.0).max(0.0) * 0.001 * self.rate) as usize;
    }

    fn listen(&mut self, buf: &[f32]) {
        for fr in buf.chunks_exact(self.ch) {
            self.write(fr);
        }
        self.looping = false;
        self.was_on = false;
        self.blend = 0.0;
    }

    fn process(&mut self, buf: &mut [f32]) {
        let bk = 1.0 / (self.rate * 0.005);
        let edge = ((self.rate * 0.002) as usize).max(1);
        for f in 0..frames(buf, self.ch) {
            let fr = f * self.ch;
            let w = self.wp * self.ch;
            self.ring[w..w + self.ch].copy_from_slice(&buf[fr..fr + self.ch]);
            self.wp = (self.wp + 1) % self.len;
            if self.on && !self.was_on && (self.chance >= 1.0 || self.rand() < self.chance) {
                self.grab();
            }
            self.was_on = self.on;
            let gated = self.gate > 0 && self.played >= self.gate;
            let target = if self.on && self.looping && !gated { 1.0 } else { 0.0 };
            self.blend += (target - self.blend).clamp(-bk, bk);
            if self.looping && target == 0.0 && self.blend <= 0.0 {
                self.looping = false;
            }
            if !self.looping {
                continue;
            }
            let n = self.cur.max(2);
            let env = (self.at.min(n - 1 - self.at.min(n - 1)) as f32 / edge as f32).min(1.0);
            let semis = (self.pitch - self.pitch_decay * self.k as f32).max(-48.0);
            let speed = if semis == 0.0 { 1.0 } else { 2f32.powf(semis / 12.0) };
            let pos = self.at as f32 * speed;
            let i0 = (pos as usize).min(self.hn - 1);
            let i1 = (i0 + 1).min(self.hn - 1);
            let t = pos - i0 as f32;
            for c in 0..self.ch {
                let mut wet = (self.held[i0 * self.ch + c] * (1.0 - t) + self.held[i1 * self.ch + c] * t) * env * self.gain;
                if self.lp_on {
                    self.lp[c] += self.lp_a * (wet - self.lp[c]);
                    wet = self.lp[c];
                }
                let i = fr + c;
                buf[i] = mixed(buf[i], wet, self.mix * self.blend);
            }
            self.at += 1;
            self.played += 1;
            if self.at >= n {
                self.at = 0;
                self.k += 1;
                self.gain *= db(-self.fade_db);
                self.cur = self.next_len();
            }
        }
    }
}

// ---------------------------------------------------------------- looper

/// Ableton's Looper: records a take, then plays it back under the live
/// sound. Record works like Live's one big button: on an empty looper it
/// records, on a loop it layers on top; switching it off closes the loop and
/// plays. Overdub while still recording closes the first take and carries
/// straight on layering. Undo swaps the last layer out (and back in again,
/// like Live). Play off stops and goes back to the start, and the loop can
/// play backwards or change speed.
struct Looper {
    ch: usize,
    buf: Vec<f32>,
    /// The loop as it was before the last layer started.
    undo: Vec<f32>,
    has_undo: bool,
    cap: usize,
    len: usize,
    wp: usize,
    pos: f64,
    /// Recording the first take.
    rec: bool,
    /// The first take was started by Record (else by Overdub).
    rec_by_record: bool,
    /// Layering over an existing loop.
    dub: bool,
    play: bool,
    reverse: bool,
    speed: f64,
    fb: f32,
    mix: f32,
    /// Loop level, eased over a few ms so stopping never clicks.
    gain: f32,
    step: f32,
    p_take: bool,
    p_clear: bool,
    p_undo: bool,
}

impl Looper {
    fn new(rate: f32, ch: usize) -> Self {
        let cap = (rate * LOOPER_MAX_MS.load(Ordering::Relaxed) as f32 / 1000.0) as usize;
        Self {
            ch,
            buf: vec![0.0; cap * ch],
            undo: Vec::new(),
            has_undo: false,
            cap,
            len: 0,
            wp: 0,
            pos: 0.0,
            rec: false,
            rec_by_record: false,
            dub: false,
            play: true,
            reverse: false,
            speed: 1.0,
            fb: 1.0,
            mix: 1.0,
            gain: 1.0,
            step: 1.0 / (rate * 0.008).max(1.0),
            p_take: false,
            p_clear: false,
            p_undo: false,
        }
    }

    fn keep_undo(&mut self) {
        let n = self.len * self.ch;
        self.undo.clear();
        self.undo.extend_from_slice(&self.buf[..n]);
        self.has_undo = true;
    }

    fn close_take(&mut self) {
        // A take closed before any frame arrived is empty (len 0, handled
        // in `process`), not a 1-frame loop of whatever stale sample the
        // buffer still held from a cleared take.
        self.len = self.wp;
        self.pos = if self.reverse && self.len > 0 { (self.len - 1) as f64 } else { 0.0 };
        self.rec = false;
    }

    fn read(&self, c: usize) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let i = self.pos.floor() as usize % self.len;
        let j = (i + 1) % self.len;
        let t = (self.pos - self.pos.floor()) as f32;
        let a = self.buf[i * self.ch + c];
        a + (self.buf[j * self.ch + c] - a) * t
    }
}

impl Effect for Looper {
    fn set(&mut self, p: &[f32]) {
        let record = at(p, 0, 0.0) >= 0.5;
        let overdub = at(p, 1, 0.0) >= 0.5;
        let clear = at(p, 2, 0.0) >= 0.5;
        let undo = at(p, 8, 0.0) >= 0.5;
        let take = record || overdub;
        self.fb = (at(p, 3, 100.0) / 100.0).clamp(0.0, 1.0);
        self.mix = at(p, 4, 100.0) / 100.0;
        self.play = at(p, 5, 1.0) >= 0.5;
        self.reverse = at(p, 6, 0.0) >= 0.5;
        self.speed = 2f64.powf(at(p, 7, 0.0) as f64 / 12.0);
        if clear && !self.p_clear {
            self.len = 0;
            self.wp = 0;
            self.pos = 0.0;
            self.rec = false;
            self.dub = false;
            self.has_undo = false;
        }
        // The first take ends when the button that started it goes off,
        // even if the other one is on now (Record, then Overdub).
        if self.rec && (!take || (self.rec_by_record && !record) || (!self.rec_by_record && !overdub)) {
            self.close_take();
        }
        if take && !self.p_take && self.len == 0 && !self.rec {
            self.wp = 0;
            self.pos = 0.0;
            self.rec = true;
            self.rec_by_record = record;
            self.has_undo = false;
        }
        let dub = take && self.len > 0 && !self.rec;
        if dub && !self.dub {
            self.keep_undo();
        }
        self.dub = dub;
        if undo && !self.p_undo && self.has_undo && self.undo.len() == self.len * self.ch {
            let n = self.len * self.ch;
            self.buf[..n].swap_with_slice(&mut self.undo[..n]);
        }
        self.p_take = take;
        self.p_clear = clear;
        self.p_undo = undo;
    }

    fn process(&mut self, buf: &mut [f32]) {
        let ch = self.ch;
        for f in 0..frames(buf, ch) {
            if self.rec {
                for c in 0..ch {
                    self.buf[self.wp * ch + c] = buf[f * ch + c];
                }
                self.wp += 1;
                if self.wp >= self.cap {
                    self.close_take();
                }
                continue;
            }
            if self.len == 0 {
                continue;
            }
            let target = if self.play { 1.0 } else { 0.0 };
            self.gain = if target > self.gain { (self.gain + self.step).min(1.0) } else if target < self.gain { (self.gain - self.step).max(0.0) } else { self.gain };
            if self.gain <= 0.0 && !self.play {
                // Stopped: the next Play starts from the top, like Live.
                self.pos = if self.reverse { (self.len - 1) as f64 } else { 0.0 };
                continue;
            }
            let at = self.pos.floor() as usize % self.len;
            for c in 0..ch {
                let i = f * ch + c;
                let input = buf[i];
                let loop_v = self.read(c);
                if self.dub && self.play {
                    let k = at * ch + c;
                    self.buf[k] = self.buf[k] * self.fb + input;
                }
                buf[i] = input + loop_v * self.mix * self.gain;
            }
            let dir = if self.reverse { -self.speed } else { self.speed };
            let n = self.len as f64;
            self.pos = (self.pos + dir).rem_euclid(n);
        }
    }
}

// ---------------------------------------------------------------- stereo widener

/// Ableton's Stereo Widener rack: louder sides, plus a short delay on the
/// sides so even a mono voice spreads out.
struct Width {
    ch: usize,
    rate: f32,
    width: f32,
    spread: usize,
    /// The right side's delay, which the offset moves away from the left's.
    spread_r: usize,
    mix: f32,
    ring: Vec<f32>,
    w: usize,
}

impl Width {
    fn new(rate: f32, ch: usize) -> Self {
        Self { ch, rate, width: 1.6, spread: 0, spread_r: 0, mix: 1.0, ring: vec![0.0; (rate * 0.06) as usize + 2], w: 0 }
    }
}

impl Effect for Width {
    fn set(&mut self, p: &[f32]) {
        self.width = at(p, 0, 160.0) / 100.0;
        let ms = at(p, 1, 12.0) * 0.001 * self.rate;
        self.spread = (ms.round() as usize).min(self.ring.len() - 1);
        self.spread_r = ((ms * (1.0 + at(p, 2, 0.0) / 100.0)).max(0.0).round() as usize).min(self.ring.len() - 1);
        self.mix = at(p, 3, 100.0) / 100.0;
    }

    fn process(&mut self, buf: &mut [f32]) {
        if self.ch < 2 {
            return;
        }
        let ch = self.ch;
        let n = self.ring.len();
        let amt = if self.spread > 0 { 0.25 * self.width } else { 0.0 };
        for fr in buf.chunks_exact_mut(ch) {
            let (l, r) = (fr[0], fr[1]);
            let m = (l + r) * 0.5;
            let s = (l - r) * 0.5;
            self.ring[self.w] = m;
            let dl = self.ring[(self.w + n - self.spread) % n];
            let dr = self.ring[(self.w + n - self.spread_r) % n];
            self.w = (self.w + 1) % n;
            let s2 = s * self.width;
            fr[0] = mixed(l, m + s2 + dl * amt, self.mix);
            fr[1] = mixed(r, m - s2 - dr * amt, self.mix);
        }
    }
}

// ---------------------------------------------------------------- delay

/// A plain delay with its own time per side; with feedback it is an echo.
/// With no feedback and the mix full up it lines a late source up, like the
/// Align Delay device.
struct Delay {
    ch: usize,
    rate: f32,
    ring: Vec<Vec<f32>>,
    w: usize,
    time: [usize; 2],
    fb: f32,
    mix: f32,
    dirty: bool,
}

impl Delay {
    fn new(rate: f32, ch: usize) -> Self {
        let n = (rate * 2.0) as usize + 2;
        Self { ch, rate, ring: vec![vec![0.0; n]; ch], w: 0, time: [0, 0], fb: 0.0, mix: 1.0, dirty: false }
    }
}

impl Effect for Delay {
    fn set(&mut self, p: &[f32]) {
        let n = self.ring.first().map(Vec::len).unwrap_or(2) - 1;
        let t = |ms: f32| ((ms * 0.001 * self.rate).round() as usize).min(n);
        self.time = [t(at(p, 0, 0.0)), t(at(p, 1, 0.0))];
        self.fb = (at(p, 2, 0.0) / 100.0).clamp(0.0, 0.95);
        self.mix = at(p, 3, 100.0) / 100.0;
    }

    /// Switched off, the echoes stop, so switching back on never plays an
    /// echo of something from minutes ago.
    fn listen(&mut self, _buf: &[f32]) {
        if self.dirty {
            for r in self.ring.iter_mut() {
                r.fill(0.0);
            }
            self.dirty = false;
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        self.dirty = true;
        let ch = self.ch;
        let n = self.ring.first().map(Vec::len).unwrap_or(1);
        for fr in buf.chunks_mut(ch) {
            for (c, x) in fr.iter_mut().enumerate() {
                let t = self.time[c.min(1)];
                let ring = &mut self.ring[c];
                let y = if t == 0 { *x } else { ring[(self.w + n - t) % n] };
                ring[self.w] = *x + y * self.fb;
                *x = mixed(*x, y, self.mix);
            }
            self.w = (self.w + 1) % n;
        }
    }
}

// ---------------------------------------------------------------- speaker sim

/// What the voice would sound like through a small speaker.
struct Speaker {
    rate: f32,
    ch: usize,
    bands: [Biquad; 3],
    st: Vec<[BqState; 3]>,
    drive: f32,
    mix: f32,
}

impl Speaker {
    fn new(rate: f32, ch: usize) -> Self {
        Self { rate, ch, bands: [Biquad::default(); 3], st: vec![[BqState::default(); 3]; ch], drive: 1.0, mix: 1.0 }
    }
}

impl Effect for Speaker {
    fn set(&mut self, p: &[f32]) {
        // low cut, high cut, bell at, bell gain, bell width, built-in drive
        const TYPES: [(f32, f32, f32, f32, f32, f32); 6] = [
            (300.0, 9000.0, 1500.0, 4.0, 1.0, 0.0),
            (700.0, 7000.0, 2500.0, 6.0, 0.8, 0.1),
            (200.0, 4500.0, 1000.0, 5.0, 1.2, 0.2),
            (150.0, 11000.0, 3000.0, 3.0, 1.5, 0.0),
            (500.0, 4000.0, 1800.0, 9.0, 0.6, 0.5),
            (90.0, 5000.0, 700.0, 4.0, 1.5, 0.3),
        ];
        let t = TYPES[(at(p, 0, 4.0).round() as usize).min(TYPES.len() - 1)];
        self.bands = [
            Biquad::highpass(t.0, 0.8, self.rate),
            Biquad::lowpass(t.1, 0.9, self.rate),
            Biquad::peak(t.2, t.3, t.4, self.rate),
        ];
        self.drive = 1.0 + (t.5 + at(p, 1, 20.0) / 100.0) * 6.0;
        self.mix = at(p, 2, 100.0) / 100.0;
    }

    fn process(&mut self, buf: &mut [f32]) {
        let norm = self.drive.tanh();
        for f in 0..frames(buf, self.ch) {
            for c in 0..self.ch {
                let i = f * self.ch + c;
                let s = &mut self.st[c];
                let mut x = buf[i];
                for b in 0..3 {
                    x = s[b].run(&self.bands[b], x);
                }
                let y = (x * self.drive).tanh() / norm;
                buf[i] = mixed(buf[i], y, self.mix);
            }
        }
    }
}

// ---------------------------------------------------------------- distortion

struct Distortion {
    rate: f32,
    ch: usize,
    pre: f32,
    style: usize,
    tone: Biquad,
    /// Tone all the way up: no lowpass at all, as on Ableton's Saturator.
    open: bool,
    /// Round the peaks after Output (Saturator's Soft Clip).
    soft: bool,
    st: Vec<BqState>,
    dc: Vec<DcBlock>,
    out: f32,
    mix: f32,
    // 2x oversampling state (audit M9): the previous driven input, the
    // shaped midpoint before it, the shaped previous sample, and the
    // previous dry sample (the decimated wet path is centred one base
    // sample late, so the dry reference is delayed to match).
    prev_x: Vec<f32>,
    prev_mid: Vec<f32>,
    prev_even: Vec<f32>,
    prev_dry: Vec<f32>,
}

fn dist_shape(x: f32, style: usize) -> f32 {
    match style {
        0 => x.tanh(),
        1 => {
            let a = x.abs();
            let s = if a < 0.8 { a } else { 0.8 + (1.0 - (-(a - 0.8) * 5.0).exp()) * 0.2 };
            s.copysign(x)
        }
        // Digital clip: flat at full scale, Ableton Saturator's Digital Clip.
        3 => x.clamp(-1.0, 1.0),
        _ => {
            if x >= 0.0 { 1.0 - (-x).exp() } else { -(1.0 - x.exp()) * 0.7 + 0.15 * x.tanh() }
        }
    }
}

/// The tone setting from which the distortion's lowpass is left out.
const DIST_TONE_OPEN: f32 = 19_999.0;

impl Distortion {
    fn new(rate: f32, ch: usize) -> Self {
        Self { rate, ch, pre: 1.0, style: 0, tone: Biquad::default(), open: false, soft: false, st: vec![BqState::default(); ch], dc: vec![DcBlock::default(); ch], out: 1.0, mix: 1.0, prev_x: vec![0.0; ch], prev_mid: vec![0.0; ch], prev_even: vec![0.0; ch], prev_dry: vec![0.0; ch] }
    }
}

impl Effect for Distortion {
    fn set(&mut self, p: &[f32]) {
        self.pre = db(at(p, 0, 18.0));
        let tone = at(p, 1, 6000.0);
        self.open = tone >= DIST_TONE_OPEN;
        // Kept under Nyquist so a low sample rate still gets a sound filter.
        self.tone = Biquad::lowpass(tone.min(self.rate * 0.45), 0.707, self.rate);
        self.style = at(p, 2, 0.0).round() as usize;
        self.out = db(at(p, 3, -6.0));
        self.mix = at(p, 4, 100.0) / 100.0;
        self.soft = at(p, 5, 0.0) >= 0.5;
    }

    fn process(&mut self, buf: &mut [f32]) {
        for f in 0..frames(buf, self.ch) {
            for c in 0..self.ch {
                let i = f * self.ch + c;
                let dry = buf[i];
                let x = dry * self.pre;
                // Waveshape at 2x (linear-interpolated midpoint sample) and
                // decimate with a triangular kernel centred on the previous
                // base sample: aliasing folds far less than shaping at 1x,
                // at the cost of one base sample of delay (the dry path is
                // delayed the same so the mix stays in phase).
                let w_mid = dist_shape((self.prev_x[c] + x) * 0.5, self.style);
                let w_even = dist_shape(x, self.style);
                let y = 0.25 * (self.prev_mid[c] + 2.0 * self.prev_even[c] + w_mid);
                self.prev_mid[c] = w_mid;
                self.prev_even[c] = w_even;
                self.prev_x[c] = x;
                let y = if self.open { y } else { self.st[c].run(&self.tone, y) };
                // Digital clip is symmetric, so it makes no offset to block,
                // and the blocker's tilt would push the flat tops past full
                // scale (Ableton's Saturator leaves its DC filter off here).
                let y = if self.style == 3 { y } else { self.dc[c].run(y) };
                let mut y = y * self.out;
                if self.soft {
                    y = y.tanh();
                }
                let d = self.prev_dry[c];
                self.prev_dry[c] = dry;
                buf[i] = mixed(d, y, self.mix);
            }
        }
    }
}

// ---------------------------------------------------------------- harmonic resonator

/// Ableton's Transmute: a bank of ringing two-pole harmonics. Every harmonic
/// is a narrow resonator tuned above the base; the incoming sound pokes them
/// all at once and they ring out at their own pitch, so a voice turns into a
/// tuned, glowing chord.
///
/// The summed bank comes out 12 dB under what it sums to, so a full-scale
/// input has headroom; the Input setting brings the level back up.
struct Resonator {
    rate: f32,
    ch: usize,
    /// Per partial: tuned frequency, damping radius and its fixed coefficients.
    freq: Vec<f32>,
    r: Vec<f32>,
    a2: Vec<f32>,
    g: Vec<f32>,
    /// a1 per partial and voice: the only coefficient wobble moves.
    a1: Vec<f32>,
    /// Each voice's tuning multiplier from the detune spread.
    voice_mul: Vec<f32>,
    /// Ring state per partial, voice and channel.
    y1: Vec<f32>,
    y2: Vec<f32>,
    /// Input history per channel; every partial of a channel shares it.
    x1: Vec<f32>,
    x2: Vec<f32>,
    count: usize,
    voices: usize,
    gain: f32,
    mix: f32,
    wobble: f32,
    lfo: f32,
    lfo_step: f32,
    tick: u32,
}

impl Resonator {
    const MAX: usize = 256;
    /// While wobbling, a1 is reworked every this many frames.
    const REFRESH: u32 = 32;

    fn new(rate: f32, ch: usize) -> Self {
        Self {
            rate,
            ch,
            // Everything sized for the biggest bank up front: settings change on
            // the sound thread, which must never wait on memory.
            freq: Vec::with_capacity(Self::MAX),
            r: Vec::with_capacity(Self::MAX),
            a2: Vec::with_capacity(Self::MAX),
            g: Vec::with_capacity(Self::MAX),
            a1: vec![0.0; Self::MAX],
            voice_mul: vec![1.0; 4],
            y1: vec![0.0; Self::MAX * ch],
            y2: vec![0.0; Self::MAX * ch],
            x1: vec![0.0; ch],
            x2: vec![0.0; ch],
            count: 0,
            voices: 1,
            gain: 1.0,
            mix: 1.0,
            wobble: 0.0,
            lfo: 0.0,
            lfo_step: 0.0,
            tick: 0,
        }
    }

    fn rebuild(&mut self, p: &[f32]) {
        let (freq, shift, stretch, harmonics, decay, hdamp, ldamp, voices, detune, wobble_rate, wobble, input) =
            (at(p, 0, 220.0), at(p, 1, 0.0), at(p, 2, 0.0), at(p, 3, 64.0), at(p, 4, 1000.0), at(p, 5, 0.0), at(p, 6, 0.0), at(p, 7, 1.0), at(p, 8, 10.0), at(p, 9, 1.0), at(p, 10, 0.0), at(p, 11, 0.0));
        let base = freq * 2f32.powf(shift / 12.0);
        let voices = voices.round().clamp(1.0, 4.0) as usize;
        // Partials times voices never goes over the bank size.
        let count = ((harmonics.round().clamp(1.0, Self::MAX as f32) as usize).min(Self::MAX / voices)).max(1);
        let spread = 1.0 + stretch / 100.0 * 0.5;
        let t = (decay * 0.001).max(1.0 / self.rate);
        let hd = hdamp / 100.0;
        let ld = ldamp / 100.0;
        let limit = self.rate * 0.45;
        self.freq.clear();
        self.r.clear();
        self.a2.clear();
        self.g.clear();
        for k in 1..=count {
            let f = base * (k as f32).powf(spread);
            if f >= limit {
                break;
            }
            // Damping shortens this partial's decay: high damp eats the top
            // harmonics, low damp the bottom ones.
            let tk = t / (1.0 + 3.0 * hd * f / 8000.0) / (1.0 + 3.0 * ld * 200.0 / f.max(1.0));
            let r = (-6.9078 / (tk * self.rate)).exp();
            self.freq.push(f);
            self.r.push(r);
            self.a2.push(r * r);
            self.g.push((1.0 - r * r) / 2.0);
        }
        // A new bank layout starts silent; any other change keeps the ring going,
        // so turning a knob never cuts or clicks the sound.
        let count = self.freq.len();
        if count != self.count || voices != self.voices {
            self.y1.fill(0.0);
            self.y2.fill(0.0);
        }
        self.count = count;
        self.voices = voices;
        for v in 0..voices {
            let cents = if voices == 1 { 0.0 } else { detune * (-1.0 + 2.0 * v as f32 / (voices - 1) as f32) };
            self.voice_mul[v] = 2f32.powf(cents / 1200.0);
        }
        self.gain = db(input);
        self.mix = at(p, 12, 100.0) / 100.0;
        self.wobble = wobble;
        self.lfo_step = wobble_rate.max(0.05) / self.rate;
        self.tune();
    }

    /// Rework every a1 from the current wobble position.
    fn tune(&mut self) {
        let m = 2f32.powf(self.wobble * (2.0 * PI * self.lfo).sin() / 1200.0);
        for pi in 0..self.count {
            let w0 = self.freq[pi] * m;
            for v in 0..self.voices {
                let f = (w0 * self.voice_mul[v]).clamp(1.0, self.rate * 0.49);
                let w = 2.0 * PI * f / self.rate;
                self.a1[pi * self.voices + v] = 2.0 * self.r[pi] * w.cos();
            }
        }
    }
}

impl Effect for Resonator {
    fn set(&mut self, p: &[f32]) {
        self.rebuild(p);
    }

    fn process(&mut self, buf: &mut [f32]) {
        if self.count == 0 {
            // No partial fits under the top end: the wet sound is silence,
            // so the mix still applies (towards 0) instead of passing dry.
            for i in 0..buf.len() {
                let x = buf[i];
                buf[i] = mixed(x, 0.0, self.mix);
            }
            return;
        }
        let (count, voices, ch) = (self.count, self.voices, self.ch);
        let wobbling = self.wobble > 0.0;
        let norm = 0.25 / voices as f32;
        let gain = self.gain;
        let mix = self.mix;
        for f in 0..frames(buf, ch) {
            if wobbling {
                if self.tick == 0 {
                    self.tune();
                }
                self.tick = (self.tick + 1) % Self::REFRESH;
                self.lfo = (self.lfo + self.lfo_step) % 1.0;
            }
            for c in 0..ch {
                let i = f * ch + c;
                let x = buf[i] * gain;
                let x1 = self.x1[c];
                let x2 = self.x2[c];
                let mut acc = 0.0f32;
                for pi in 0..count {
                    let g = self.g[pi];
                    let a2 = self.a2[pi];
                    let abase = pi * voices;
                    let ybase = abase * ch + c;
                    for v in 0..voices {
                        let yi = ybase + v * ch;
                        let y1 = self.y1[yi];
                        let y2 = self.y2[yi];
                        let y = g * (x - x2) + self.a1[abase + v] * y1 - a2 * y2;
                        self.y2[yi] = y1;
                        self.y1[yi] = y;
                        acc += y;
                    }
                }
                self.x2[c] = x1;
                self.x1[c] = x;
                // Soft-limited as the other ringing wet paths are: a bank
                // driven hard at a partial can sum far past full scale.
                buf[i] = mixed(buf[i], soft_clip(acc * norm, 1.0), mix);
            }
        }
    }
}

// ---------------------------------------------------------------- auto filter

/// A resonant low-pass whose cut-off is swept by an LFO and pushed up by how
/// loud the sound is. Two stages give the 24 dB-per-octave slope; the output
/// is soft-limited so full resonance whistles instead of blowing up.
struct AutoFilter {
    rate: f32,
    ch: usize,
    base: f32,
    q: f32,
    lfo_step: f32,
    lfo_amount: f32,
    env_amount: f32,
    mix: f32,
    phase: f32,
    env: f32,
    atk: f32,
    rel: f32,
    bands: [Biquad; 2],
    st: Vec<[BqState; 2]>,
}

impl AutoFilter {
    fn new(rate: f32, ch: usize) -> Self {
        Self { rate, ch, base: 800.0, q: 1.0, lfo_step: 0.0, lfo_amount: 0.0, env_amount: 0.0, mix: 1.0, phase: 0.0, env: 0.0, atk: coef(2.0, rate), rel: coef(100.0, rate), bands: [Biquad::default(); 2], st: vec![[BqState::default(); 2]; ch] }
    }
}

impl Effect for AutoFilter {
    fn set(&mut self, p: &[f32]) {
        self.base = at(p, 0, 800.0);
        // Resonance squared, capped at a Q of about 12: past that the peak
        // mostly makes noise, and the soft limit below tames the rest.
        let r = (at(p, 1, 30.0) / 100.0).clamp(0.0, 1.0);
        self.q = (0.707 + r * r * 11.0).min(12.0);
        self.lfo_step = at(p, 2, 0.5) / self.rate;
        self.lfo_amount = at(p, 3, 0.0) / 100.0;
        self.env_amount = at(p, 4, 0.0) / 100.0;
        self.mix = at(p, 5, 100.0) / 100.0;
    }

    fn process(&mut self, buf: &mut [f32]) {
        let hi = (20000.0f32).min(self.rate * 0.45);
        for f in 0..frames(buf, self.ch) {
            let frame = &buf[f * self.ch..f * self.ch + self.ch];
            let peak = frame.iter().fold(0f32, |m, x| m.max(x.abs()));
            let k = if peak > self.env { self.atk } else { self.rel };
            self.env += (peak - self.env) * (1.0 - k);
            self.phase = (self.phase + self.lfo_step) % 1.0;
            let lfo = (2.0 * PI * self.phase).sin();
            // Sweep in octaves: up to three from the LFO (both ways) and up
            // to four more pushed up by loudness, clamped at the top end.
            let oct = lfo * self.lfo_amount * 3.0 + self.env.min(1.0) * self.env_amount * 4.0;
            let freq = (self.base * 2f32.powf(oct)).clamp(20.0, hi);
            self.bands = [Biquad::lowpass(freq, self.q, self.rate), Biquad::lowpass(freq, 0.707, self.rate)];
            for c in 0..self.ch {
                let i = f * self.ch + c;
                let dry = buf[i];
                let s = &mut self.st[c];
                let mut y = s[0].run(&self.bands[0], dry);
                y = s[1].run(&self.bands[1], y);
                buf[i] = mixed(dry, soft_clip(y, 1.0), self.mix);
            }
        }
    }
}

// ---------------------------------------------------------------- echo

/// Filtered repeats, Live-Echo style: each echo goes through a low-pass on
/// its way round, so repeats darken as they fade. Ping-pong crosses the
/// feedback to the other side; freeze stops new input and holds the ring.
struct Echo {
    ch: usize,
    rate: f32,
    ring: Vec<Vec<f32>>,
    w: usize,
    delay: usize,
    fb: f32,
    lp: Biquad,
    lp_st: Vec<BqState>,
    freeze: bool,
    pingpong: bool,
    mix: f32,
    dry: Vec<f32>,
    filt: Vec<f32>,
    dirty: bool,
}

impl Echo {
    fn new(rate: f32, ch: usize) -> Self {
        // Holds the longest synced repeat: a 1/2 note at 30 BPM is 4000 ms.
        // (The Time knob itself still tops out at 2000 ms.)
        let n = (rate * 4.0) as usize + 2;
        Self { ch, rate, ring: vec![vec![0.0; n]; ch], w: 0, delay: 1, fb: 0.0, lp: Biquad::default(), lp_st: vec![BqState::default(); ch], freeze: false, pingpong: true, mix: 1.0, dry: vec![0.0; ch], filt: vec![0.0; ch], dirty: false }
    }
}

impl Effect for Echo {
    fn set(&mut self, p: &[f32]) {
        let n = self.ring.first().map(Vec::len).unwrap_or(2);
        // Synced (params 6, 7, appended after Mix), the time follows the
        // tempo and Division, clamped to the ring; off, the Time knob
        // exactly as before. Missing appended params default to off / 1/4.
        let ring_ms = n as f32 * 1000.0 / self.rate;
        let time_ms = echo_time_ms(at(p, 6, 0.0) >= 0.5, at(p, 7, 1.0).max(0.0) as usize, at(p, 0, 375.0), tempo_bpm(), ring_ms);
        self.delay = ((time_ms * 0.001 * self.rate).round() as usize).clamp(1, n - 1);
        self.fb = (at(p, 1, 35.0) / 100.0).clamp(0.0, 0.95);
        self.lp = Biquad::lowpass(at(p, 2, 4000.0), 0.707, self.rate);
        self.freeze = at(p, 3, 0.0) >= 0.5;
        self.pingpong = at(p, 4, 1.0) >= 0.5;
        self.mix = at(p, 5, 100.0) / 100.0;
    }

    /// Switched off, the repeats stop, like Delay.
    fn listen(&mut self, _buf: &[f32]) {
        if self.dirty {
            for r in self.ring.iter_mut() {
                r.fill(0.0);
            }
            self.lp_st.fill(BqState::default());
            self.dirty = false;
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        self.dirty = true;
        let ch = self.ch;
        let n = self.ring.first().map(Vec::len).unwrap_or(1);
        // Frozen, the loop rings at near-full feedback with no new input, so
        // the tail holds instead of fading at the Feedback setting. The
        // feedback is per-second (0.98 per repeat at the 375 ms default,
        // scaled so every delay time holds at that same per-second rate):
        // a flat 0.98 per repeat killed a short-delay freeze in under a
        // second, exactly where Live's freeze holds indefinitely.
        let fb = if self.freeze { 0.98f32.powf(self.delay as f32 / self.rate / 0.375) } else { self.fb };
        for f in 0..frames(buf, ch) {
            for c in 0..ch {
                let i = f * ch + c;
                self.dry[c] = buf[i];
                let read = self.ring[c][(self.w + n - self.delay) % n];
                self.filt[c] = self.lp_st[c].run(&self.lp, read);
            }
            for c in 0..ch {
                let src = if self.pingpong && ch >= 2 && c < 2 { 1 - c } else { c };
                let input = if self.freeze { 0.0 } else { self.dry[src] };
                self.ring[c][self.w] = soft_clip(input + self.filt[src] * fb, 1.5);
                let wet = self.dry[c] + self.filt[c];
                buf[f * ch + c] = mixed(self.dry[c], wet, self.mix);
            }
            self.w = (self.w + 1) % n;
        }
    }
}

/// Reads a ring `delay` samples behind the write position, with a straight
/// line between the two nearest samples.
fn read_interp(ring: &[f32], w: usize, delay: f32) -> f32 {
    let n = ring.len() as f32;
    let pos = w as f32 - delay;
    let lo = pos.floor();
    let frac = pos - lo;
    let i0 = lo.rem_euclid(n) as usize;
    let i1 = (i0 + 1) % ring.len();
    ring[i0] + (ring[i1] - ring[i0]) * frac
}

// ---------------------------------------------------------------- chorus-ensemble

/// A centre dry voice plus a few copies on short wobbling delays, each
/// wobbling out of phase with the others. Feedback feeds the copies round.
struct ChorusEnsemble {
    ch: usize,
    rate: f32,
    ring: Vec<Vec<f32>>,
    w: usize,
    rate_hz: f32,
    depth_ms: f32,
    voices: usize,
    fb: f32,
    mix: f32,
    phase: f32,
    dirty: bool,
}

impl ChorusEnsemble {
    fn new(rate: f32, ch: usize) -> Self {
        let n = ((rate * 0.05) as usize).max(4) + 2;
        Self { ch, rate, ring: vec![vec![0.0; n]; ch], w: 0, rate_hz: 0.8, depth_ms: 6.0, voices: 3, fb: 0.0, mix: 0.5, phase: 0.0, dirty: false }
    }
}

impl Effect for ChorusEnsemble {
    fn set(&mut self, p: &[f32]) {
        self.rate_hz = at(p, 0, 0.8);
        self.depth_ms = at(p, 1, 6.0);
        self.voices = 2 + (at(p, 2, 1.0).round() as usize).min(2);
        self.fb = (at(p, 3, 10.0) / 100.0).clamp(0.0, 0.8);
        self.mix = at(p, 4, 50.0) / 100.0;
    }

    /// Switched off, the copies stop feeding back, like Delay.
    fn listen(&mut self, _buf: &[f32]) {
        if self.dirty {
            for r in self.ring.iter_mut() {
                r.fill(0.0);
            }
            self.dirty = false;
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        self.dirty = true;
        let ch = self.ch;
        let n = self.ring.first().map(Vec::len).unwrap_or(1);
        let max_delay = (n - 2) as f32;
        let step = self.rate_hz / self.rate;
        for f in 0..frames(buf, ch) {
            self.phase = (self.phase + step) % 1.0;
            for c in 0..ch {
                let dry = buf[f * ch + c];
                let mut sum = 0.0f32;
                for v in 0..self.voices {
                    let centre = 12.0 + v as f32 * 4.0;
                    let vp = self.phase + v as f32 / self.voices as f32;
                    let ms = (centre + (2.0 * PI * vp).sin() * self.depth_ms).clamp(0.5, 45.0);
                    let delay = (ms * 0.001 * self.rate).clamp(1.0, max_delay);
                    sum += read_interp(&self.ring[c], self.w, delay);
                }
                let avg = sum / self.voices as f32;
                self.ring[c][self.w] = soft_clip(dry + avg * self.fb, 1.5);
                buf[f * ch + c] = mixed(dry, dry + avg, self.mix);
            }
            self.w = (self.w + 1) % n;
        }
    }
}

// ---------------------------------------------------------------- phaser-flanger

/// One knob set, two swooshes. Phaser sweeps four all-pass stages and feeds
/// their output back; Flanger sweeps a very short delay and feeds that back.
/// The Mode pick (default Flanger) chooses between them.
struct PhaserFlanger {
    ch: usize,
    rate: f32,
    flanger: bool,
    rate_hz: f32,
    depth: f32,
    fb: f32,
    mix: f32,
    phase: f32,
    ring: Vec<Vec<f32>>,
    w: usize,
    bands: [Biquad; 4],
    ap_st: Vec<[BqState; 4]>,
    ap_prev: Vec<f32>,
}

impl PhaserFlanger {
    fn new(rate: f32, ch: usize) -> Self {
        let n = ((rate * 0.02) as usize).max(4) + 2;
        Self { ch, rate, flanger: true, rate_hz: 0.3, depth: 0.7, fb: 0.3, mix: 0.5, phase: 0.0, ring: vec![vec![0.0; n]; ch], w: 0, bands: [Biquad::default(); 4], ap_st: vec![[BqState::default(); 4]; ch], ap_prev: vec![0.0; ch] }
    }
}

impl Effect for PhaserFlanger {
    fn set(&mut self, p: &[f32]) {
        self.flanger = at(p, 0, 1.0).round() >= 1.0;
        self.rate_hz = at(p, 1, 0.3);
        self.depth = (at(p, 2, 70.0) / 100.0).clamp(0.0, 1.0);
        self.fb = (at(p, 3, 30.0) / 100.0).clamp(0.0, 0.95);
        self.mix = at(p, 4, 50.0) / 100.0;
    }

    fn process(&mut self, buf: &mut [f32]) {
        let ch = self.ch;
        let n = self.ring.first().map(Vec::len).unwrap_or(1);
        let step = self.rate_hz / self.rate;
        if self.flanger {
            let max_delay = (n - 2) as f32;
            for f in 0..frames(buf, ch) {
                self.phase = (self.phase + step) % 1.0;
                let lfo = (2.0 * PI * self.phase).sin();
                let ms = (7.0 + lfo * self.depth * 6.5).clamp(0.2, 15.0);
                let delay = (ms * 0.001 * self.rate).clamp(1.0, max_delay);
                for c in 0..ch {
                    let i = f * ch + c;
                    let dry = buf[i];
                    let delayed = read_interp(&self.ring[c], self.w, delay);
                    self.ring[c][self.w] = soft_clip(dry + delayed * self.fb, 1.5);
                    buf[i] = mixed(dry, dry + delayed, self.mix);
                }
                self.w = (self.w + 1) % n;
            }
        } else {
            // Each stage sits a little higher than the last, so the sweep
            // drags several notches across the sound at once.
            const MULT: [f32; 4] = [1.0, 1.35, 1.8, 2.4];
            let hi = (12000.0f32).min(self.rate * 0.4);
            for f in 0..frames(buf, ch) {
                self.phase = (self.phase + step) % 1.0;
                let lfo = (2.0 * PI * self.phase).sin();
                let base = 900.0 * 2f32.powf(lfo * self.depth * 2.0);
                for (k, m) in MULT.iter().enumerate() {
                    self.bands[k] = Biquad::allpass((base * m).clamp(40.0, hi), 0.9, self.rate);
                }
                for c in 0..ch {
                    let i = f * ch + c;
                    let dry = buf[i];
                    let mut y = dry + self.ap_prev[c] * self.fb;
                    let s = &mut self.ap_st[c];
                    for (k, b) in self.bands.iter().enumerate() {
                        y = s[k].run(b, y);
                    }
                    let y = soft_clip(y, 1.0);
                    self.ap_prev[c] = y;
                    buf[i] = mixed(dry, y, self.mix);
                }
            }
        }
    }
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx::catalogue::KINDS;

    const RATE: f32 = 48_000.0;

    fn sine(freq: f32, amp: f32, secs: f32, ch: usize) -> Vec<f32> {
        let n = (RATE * secs) as usize;
        let mut v = Vec::with_capacity(n * ch);
        for i in 0..n {
            let x = (2.0 * PI * freq * i as f32 / RATE).sin() * amp;
            for _ in 0..ch {
                v.push(x);
            }
        }
        v
    }

    fn peak(v: &[f32]) -> f32 {
        v.iter().fold(0f32, |m, x| m.max(x.abs()))
    }

    /// Energy at one frequency over a slice (Goertzel).
    fn tone_power(v: &[f32], f: f32) -> f32 {
        let c = 2.0 * (2.0 * PI * f / RATE).cos();
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for &x in v {
            let s0 = x + c * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        s1 * s1 + s2 * s2 - c * s1 * s2
    }

    fn with(kind: &str, ch: usize, set: &[(&str, f32)]) -> Box<dyn Effect> {
        let k = catalogue::find(kind).unwrap();
        let mut p = k.defaults();
        for (id, v) in set {
            let i = k.params.iter().position(|q| q.id == *id).unwrap_or_else(|| panic!("{kind} has no {id}"));
            p[i] = *v;
        }
        let mut fx = make(kind, RATE, ch).unwrap();
        fx.set(&p);
        fx
    }

    fn looper_params(set: &[(&str, f32)]) -> Vec<f32> {
        let k = catalogue::find("looper").unwrap();
        let mut p = k.defaults();
        for (id, v) in set {
            p[k.index(id).unwrap()] = *v;
        }
        p
    }

    /// A ramp that never repeats, so each sample says where it came from.
    fn ramp(n: usize) -> Vec<f32> {
        (0..n).map(|i| i as f32 / n as f32).collect()
    }

    #[test]
    fn repeat_starts_on_the_press_with_the_slice_before_it() {
        let slice_ms = 100.0;
        let slice = (slice_ms * 0.001 * RATE) as usize;
        let mut fx = with("repeat", 1, &[("slice", slice_ms), ("fade", 0.0)]);
        let src = ramp(48_000);
        let press = 24_000;
        let mut a = src[..press].to_vec();
        fx.process(&mut a);
        assert_eq!(a, src[..press].to_vec(), "repeat off: the sound goes past untouched");
        let k = catalogue::find("repeat").unwrap();
        let mut p = k.defaults();
        p[k.index("repeat").unwrap()] = 1.0;
        p[k.index("slice").unwrap()] = slice_ms;
        p[k.index("fade").unwrap()] = 0.0;
        fx.set(&p);
        let mut b = src[press..press + 1024].to_vec();
        fx.process(&mut b);
        // Past the 5 ms blend and 2 ms edge, the output is the slice that
        // ended on the press sample, read from its start.
        let i = 480;
        let want = src[press + 1 - slice + i];
        assert!((b[i] - want).abs() < 1e-6, "sample {i}: got {} want {want}", b[i]);
    }

    #[test]
    fn utility_flips_swaps_and_folds_like_live() {
        let k = catalogue::find("volume").unwrap();
        let run = |set: &[(&str, f32)], l: f32, r: f32| {
            let mut p = k.defaults();
            for (id, v) in set {
                p[k.index(id).unwrap()] = *v;
            }
            let mut fx = make("volume", RATE, 2).unwrap();
            fx.set(&p);
            let mut b: Vec<f32> = (0..4096).flat_map(|_| [l, r]).collect();
            fx.process(&mut b);
            (b[b.len() - 2], b[b.len() - 1])
        };
        let (l, r) = run(&[], 0.5, 0.25);
        assert!((l - 0.5).abs() < 1e-4 && (r - 0.25).abs() < 1e-4, "defaults leave it alone");
        let (l, _) = run(&[("phase_l", 1.0)], 0.5, 0.25);
        assert!((l + 0.5).abs() < 1e-4, "flip left turns it over");
        let (l, r) = run(&[("channel", 3.0)], 0.5, 0.25);
        assert!((l - 0.25).abs() < 1e-4 && (r - 0.5).abs() < 1e-4, "swap");
        let (l, r) = run(&[("mono", 1.0)], 0.5, 0.25);
        assert!((l - 0.375).abs() < 1e-4 && (r - 0.375).abs() < 1e-4, "mono folds to the middle");
        let (l, r) = run(&[("mute", 1.0)], 0.5, 0.25);
        assert!(l.abs() < 1e-3 && r.abs() < 1e-3, "mute is silent");
        // A steady (very low) level is all bass, so Bass Mono folds it.
        let (l, r) = run(&[("bass_mono", 1.0)], 0.5, -0.5);
        assert!(l.abs() < 0.05 && r.abs() < 0.05, "bass mono folds the low end: {l} {r}");
    }

    #[test]
    fn channel_eq_cuts_rumble_and_sets_the_level() {
        let k = catalogue::find("channel-eq").unwrap();
        assert_eq!(k.params.len(), 6);
        let mut fx = make("channel-eq", RATE, 1).unwrap();
        // Flat passes a steady tone through untouched.
        fx.set(&[0.0, 0.0, 1000.0, 0.0, 0.0, 0.0]);
        let tone = |hz: f32| (0..9600).map(|i| (2.0 * PI * hz * i as f32 / RATE).sin() * 0.5).collect::<Vec<f32>>();
        let mut a = tone(1000.0);
        fx.process(&mut a);
        assert!((peak(&a[4800..]) - 0.5).abs() < 0.01, "flat changed the level: {}", peak(&a[4800..]));
        // The rumble cut takes 30 Hz down a lot.
        let mut fx = make("channel-eq", RATE, 1).unwrap();
        fx.set(&[1.0, 0.0, 1000.0, 0.0, 0.0, 0.0]);
        let mut b = tone(30.0);
        fx.process(&mut b);
        assert!(peak(&b[4800..]) < 0.1, "rumble left: {}", peak(&b[4800..]));
        // Output -6 dB halves it.
        let mut fx = make("channel-eq", RATE, 1).unwrap();
        fx.set(&[0.0, 0.0, 1000.0, 0.0, 0.0, -6.0206]);
        let mut c = tone(1000.0);
        fx.process(&mut c);
        assert!((peak(&c[4800..]) - 0.25).abs() < 0.01, "output: {}", peak(&c[4800..]));
    }

    #[test]
    fn repeat_switched_off_still_listens() {
        let slice_ms = 50.0;
        let slice = (slice_ms * 0.001 * RATE) as usize;
        let k = catalogue::find("repeat").unwrap();
        let mut p = k.defaults();
        p[k.index("repeat").unwrap()] = 1.0;
        p[k.index("slice").unwrap()] = slice_ms;
        p[k.index("fade").unwrap()] = 0.0;
        let mut fx = make("repeat", RATE, 1).unwrap();
        fx.set(&p);
        let src = ramp(20_000);
        fx.listen(&src[..10_000]);
        let mut b = src[10_000..11_024].to_vec();
        fx.process(&mut b);
        let want = src[10_000 + 1 - slice + 480];
        assert!((b[480] - want).abs() < 1e-6, "the first press after switching on repeats what was heard while off");
    }

    #[test]
    fn delay_and_reverb_drop_old_sound_while_off() {
        let src = ramp(4800);
        for id in ["delay", "reverb"] {
            let k = catalogue::find(id).unwrap();
            let mut p = k.defaults();
            if id == "delay" {
                p[0] = 100.0;
                p[1] = 100.0;
                p[2] = 50.0;
            }
            let mut fx = make(id, RATE, 2).unwrap();
            fx.set(&p);
            let mut a: Vec<f32> = src.iter().flat_map(|&x| [x, x]).collect();
            fx.process(&mut a);
            fx.listen(&a);
            let mut quiet = vec![0f32; 9600];
            fx.process(&mut quiet);
            assert!(peak(&quiet) < 1e-6, "{id} played old sound after being off: {}", peak(&quiet));
        }
    }

    #[test]
    fn tape_stop_comes_back_live_after_being_off() {
        let k = catalogue::find("tape-stop").unwrap();
        let mut p = k.defaults();
        p[0] = 1.0;
        let mut fx = make("tape-stop", RATE, 1).unwrap();
        fx.set(&p);
        let src = ramp(20_000);
        let mut a = src[..9_600].to_vec();
        fx.process(&mut a);
        fx.listen(&src[9_600..12_000]);
        p[0] = 0.0;
        fx.set(&p);
        let mut b = src[12_000..12_256].to_vec();
        fx.process(&mut b);
        assert_eq!(b, src[12_000..12_256].to_vec(), "switched off while stopped, it comes back playing live");
    }

    #[test]
    fn repeat_chance_zero_never_repeats_and_gate_stops() {
        let src = ramp(9_600);
        let mut fx = with("repeat", 1, &[("repeat", 1.0), ("chance", 0.0)]);
        let mut b = src.clone();
        fx.process(&mut b);
        assert_eq!(b, src, "chance 0: nothing repeats");
        let mut fx = with("repeat", 1, &[("slice", 50.0), ("gate", 100.0)]);
        let mut a = src[..4800].to_vec();
        fx.process(&mut a);
        let k = catalogue::find("repeat").unwrap();
        let mut p = k.defaults();
        for (id, v) in [("repeat", 1.0), ("slice", 50.0), ("gate", 100.0)] {
            p[k.index(id).unwrap()] = v;
        }
        fx.set(&p);
        let mut c = vec![0.25f32; 9_600];
        fx.process(&mut c);
        assert!((c[9_000] - 0.25).abs() < 1e-6, "after the gate time the plain sound comes back: {}", c[9_000]);
    }

    #[test]
    fn looper_records_plays_under_the_voice_and_undoes() {
        let mut fx = make("looper", RATE, 1).unwrap();
        fx.set(&looper_params(&[("capture", 1.0)]));
        let take = vec![0.5f32; 4800];
        let mut b = take.clone();
        fx.process(&mut b);
        assert_eq!(b, take, "while recording you hear yourself, once");
        fx.set(&looper_params(&[]));
        let mut quiet = vec![0.0f32; 4800];
        fx.process(&mut quiet);
        assert!((quiet[100] - 0.5).abs() < 1e-4, "the loop plays back: {} {} {}", quiet[0], quiet[100], quiet[4799]);
        let mut live = vec![0.25f32; 4800];
        fx.process(&mut live);
        assert!((live[100] - 0.75).abs() < 1e-4, "the live voice still passes over the loop");
        // Overdub one pass, then undo it.
        fx.set(&looper_params(&[("overdub", 1.0)]));
        let mut layer = vec![0.1f32; 4800];
        fx.process(&mut layer);
        fx.set(&looper_params(&[]));
        let mut q = vec![0.0f32; 4800];
        fx.process(&mut q);
        assert!((q[100] - 0.6).abs() < 1e-3, "the layer was added: {}", q[100]);
        fx.set(&looper_params(&[("undo", 1.0)]));
        fx.set(&looper_params(&[]));
        let mut q = vec![0.0f32; 4800];
        fx.process(&mut q);
        assert!((q[100] - 0.5).abs() < 1e-3, "undo took the layer back: {}", q[100]);
        // Pause goes quiet, clear empties it.
        fx.set(&looper_params(&[("play", 0.0)]));
        let mut q = vec![0.0f32; 4800];
        fx.process(&mut q);
        assert!(q[4000].abs() < 1e-6, "paused");
        fx.set(&looper_params(&[("clear", 1.0)]));
        let mut q = vec![0.0f32; 4800];
        fx.process(&mut q);
        assert!(peak(&q) < 1e-6, "cleared");
    }

    #[test]
    fn looper_record_then_overdub_then_play_is_heard() {
        // The Stream Deck run that went silent: Record, Overdub ("add"), Play.
        let mut fx = make("looper", RATE, 1).unwrap();
        fx.set(&looper_params(&[("capture", 1.0)]));
        let mut b = vec![0.5f32; 4800];
        fx.process(&mut b);
        fx.set(&looper_params(&[("overdub", 1.0)]));
        let mut layer = vec![0.1f32; 4800];
        fx.process(&mut layer);
        assert!((layer[100] - 0.6).abs() < 1e-3, "Overdub closed the take: it plays while the layer goes on: {}", layer[100]);
        fx.set(&looper_params(&[]));
        let mut q = vec![0.0f32; 4800];
        fx.process(&mut q);
        assert!((q[100] - 0.6).abs() < 1e-3, "Play: the loop and its layer are heard: {}", q[100]);
        fx.set(&looper_params(&[("undo", 1.0)]));
        fx.set(&looper_params(&[]));
        let mut q = vec![0.0f32; 4800];
        fx.process(&mut q);
        assert!((q[100] - 0.5).abs() < 1e-3, "undo takes the layer back to the first take: {}", q[100]);
    }

    #[test]
    fn looper_overdub_on_empty_records_and_stop_goes_to_the_top() {
        let mut fx = make("looper", RATE, 1).unwrap();
        fx.set(&looper_params(&[("overdub", 1.0)]));
        let mut ramp: Vec<f32> = (0..1000).map(|i| i as f32 / 1000.0).collect();
        fx.process(&mut ramp);
        fx.set(&looper_params(&[]));
        let mut q = vec![0.0f32; 500];
        fx.process(&mut q);
        assert!((q[300] - 0.3).abs() < 0.01, "Overdub on an empty looper recorded a take: {}", q[300]);
        fx.set(&looper_params(&[("play", 0.0)]));
        let mut q = vec![0.0f32; 2000];
        fx.process(&mut q);
        assert!(q[1999].abs() < 1e-6, "stopped");
        fx.set(&looper_params(&[]));
        let mut q = vec![0.0f32; 10];
        fx.process(&mut q);
        assert!(q[5] < 0.02, "Play after Stop starts from the top: {:?}", &q[..6]);
    }

    #[test]
    fn looper_record_on_a_loop_layers_instead_of_wiping() {
        let mut fx = make("looper", RATE, 1).unwrap();
        fx.set(&looper_params(&[("capture", 1.0)]));
        let mut b = vec![0.5f32; 4800];
        fx.process(&mut b);
        fx.set(&looper_params(&[]));
        fx.set(&looper_params(&[("capture", 1.0)]));
        let mut layer = vec![0.1f32; 4800];
        fx.process(&mut layer);
        fx.set(&looper_params(&[]));
        let mut q = vec![0.0f32; 4800];
        fx.process(&mut q);
        assert!((q[100] - 0.6).abs() < 1e-3, "the second Record added a layer: {}", q[100]);
    }

    #[test]
    fn looper_plays_backwards_and_faster() {
        let mut fx = make("looper", RATE, 1).unwrap();
        fx.set(&looper_params(&[("capture", 1.0)]));
        let mut ramp: Vec<f32> = (0..1000).map(|i| i as f32 / 1000.0).collect();
        fx.process(&mut ramp);
        fx.set(&looper_params(&[("reverse", 1.0)]));
        let mut q = vec![0.0f32; 10];
        fx.process(&mut q);
        assert!(q[5] > 0.9, "backwards starts from the end: {:?}", &q[..6]);
        fx.set(&looper_params(&[("clear", 1.0)]));
        fx.set(&looper_params(&[("capture", 1.0)]));
        let mut ramp: Vec<f32> = (0..1000).map(|i| i as f32 / 1000.0).collect();
        fx.process(&mut ramp);
        fx.set(&looper_params(&[("speed", 12.0)]));
        let mut q = vec![0.0f32; 100];
        fx.process(&mut q);
        assert!((q[50] - 0.1).abs() < 0.01, "double speed covers twice the take: {}", q[50]);
    }

    #[test]
    fn widener_spreads_a_mono_voice_and_delay_waits() {
        let mono = sine(300.0, 0.3, 0.2, 2);
        let mut w = mono.clone();
        with("width", 2, &[]).process(&mut w);
        let side: f32 = w.chunks(2).map(|f| (f[0] - f[1]).abs()).fold(0.0, f32::max);
        assert!(side > 0.05, "a mono voice now has sides: {side}");
        let mut m = mono.clone();
        with("width", 2, &[("width", 0.0), ("spread", 0.0)]).process(&mut m);
        let side: f32 = m.chunks(2).map(|f| (f[0] - f[1]).abs()).fold(0.0, f32::max);
        assert!(side < 1e-6, "width 0 is mono");
        // The offset moves only the right side's delay: 10 ms on the left, 13 ms on the right.
        let click = |off: f32| {
            let mut b = vec![0.0f32; 2 * 4800];
            b[0] = 1.0;
            b[1] = 1.0;
            with("width", 2, &[("width", 100.0), ("spread", 10.0), ("offset", off)]).process(&mut b);
            b
        };
        let (flat, off) = (click(0.0), click(30.0));
        assert_eq!(flat[2 * 480], off[2 * 480], "the left side is not moved");
        assert!(flat[2 * 480 + 1] != 0.0 && off[2 * 480 + 1] == 0.0, "the right side no longer lands at 10 ms");
        assert!(off[2 * 624 + 1] != 0.0, "it lands 30% later instead");
        let mut d = vec![0.0f32; 2 * 4800];
        d[0] = 1.0;
        d[1] = 1.0;
        with("delay", 2, &[("left", 0.0), ("right", 50.0)]).process(&mut d);
        assert_eq!(d[0], 1.0, "left goes straight through");
        assert_eq!(d[1], 0.0, "right waits");
        assert_eq!(d[2 * 2400 + 1], 1.0, "right arrives 50 ms later");
    }

    #[test]
    fn filter_shapes_land_where_asked() {
        let b = Biquad::peak(1000.0, 6.0, 1.0, RATE);
        assert!((b.response_db(1000.0, RATE) - 6.0).abs() < 0.1);
        assert!(b.response_db(100.0, RATE).abs() < 0.5);
        let hp = Biquad::highpass(100.0, 0.707, RATE);
        assert!((hp.response_db(100.0, RATE) + 3.0).abs() < 0.2);
        assert!(hp.response_db(25.0, RATE) < -20.0);
        let ls = Biquad::lowshelf(200.0, -6.0, 1.0, RATE);
        assert!((ls.response_db(20.0, RATE) + 6.0).abs() < 0.3);
        let hs = Biquad::highshelf(5000.0, 4.0, 1.0, RATE);
        assert!((hs.response_db(20000.0, RATE) - 4.0).abs() < 0.3);
    }

    #[test]
    fn equaliser_at_rest_leaves_sound_alone() {
        // Low cut at 20 is off; everything else rests flat by default.
        let mut fx = with("equaliser", 2, &[("low_cut", 20.0)]);
        let src = sine(440.0, 0.5, 0.2, 2);
        let mut v = src.clone();
        fx.process(&mut v);
        assert_eq!(v, src);
    }

    #[test]
    fn limiter_never_passes_the_ceiling() {
        let mut fx = with("limiter", 2, &[("ceiling", -3.0), ("push", 12.0), ("lookahead", 2.0)]);
        let mut v = sine(200.0, 0.9, 0.5, 2);
        // A sudden spike as well.
        v[9_000] = 1.0;
        v[9_001] = -1.0;
        fx.process(&mut v);
        assert!(peak(&v) <= db(-3.0) + 1e-4, "peak {}", peak(&v));
        assert!(fx.reduction() > 3.0);
    }

    #[test]
    fn limiter_turns_down_around_a_short_spike() {
        // Quiet signal, a moderate frame and then one loud frame. Look-ahead must
        // pull the moderate frame down with the spike's gain, and nothing may
        // pass the ceiling.
        let mut fx = with("limiter", 2, &[("ceiling", -3.0), ("push", 12.0), ("lookahead", 2.0)]);
        let mut v = sine(200.0, 0.05, 0.5, 2);
        let f = 10_000 * 2;
        v[f] = 0.3; v[f + 1] = 0.3;
        v[f + 2] = 1.0; v[f + 3] = 1.0;
        fx.process(&mut v);
        let look = (2.0f32 * 0.001 * RATE) as usize;
        let moderate = v[(10_000 + look) * 2].abs();
        assert!(moderate < 0.3, "moderate frame before spike is {moderate}, want turned down");
        assert!(peak(&v) <= db(-3.0) + 1e-4, "peak {}", peak(&v));
    }

    #[test]
    fn gate_closes_on_quiet_and_opens_on_voice() {
        let mut fx = with("gate", 1, &[("open", -40.0), ("floor", -90.0), ("hold", 10.0), ("release", 20.0)]);
        let mut quiet = sine(300.0, db(-60.0), 0.5, 1);
        fx.process(&mut quiet);
        assert!(peak(&quiet[quiet.len() / 2..]) < 1e-4);
        let mut loud = sine(300.0, db(-10.0), 0.3, 1);
        fx.process(&mut loud);
        assert!(peak(&loud[loud.len() / 2..]) > db(-11.0));
    }

    #[test]
    fn compressor_turns_loud_parts_down() {
        let mut fx = with("tube-compressor", 2, &[("threshold", -20.0), ("ratio", 4.0), ("warmth", 0.0), ("makeup", 0.0)]);
        let mut v = sine(500.0, db(-2.0), 1.0, 2);
        fx.process(&mut v);
        let tail = peak(&v[v.len() / 2..]);
        // 18 dB over at 4:1 lands about 13 dB down.
        assert!(to_db(tail) < -10.0, "tail at {} dB", to_db(tail));
        assert!(fx.reduction() > 10.0);
    }

    #[test]
    fn de_esser_cuts_hiss_not_body() {
        let mut fx = with("de-esser", 1, &[("frequency", 5000.0), ("threshold", -40.0), ("amount", 12.0)]);
        let mut hiss = sine(8000.0, 0.5, 0.5, 1);
        fx.process(&mut hiss);
        assert!(to_db(peak(&hiss[hiss.len() / 2..])) < to_db(0.5) - 6.0);
        let mut fx = with("de-esser", 1, &[("frequency", 5000.0), ("threshold", -40.0), ("amount", 12.0)]);
        let mut body = sine(200.0, 0.5, 0.5, 1);
        fx.process(&mut body);
        assert!(to_db(peak(&body[body.len() / 2..])) > to_db(0.5) - 1.0);
    }

    #[test]
    fn pitch_at_zero_is_untouched() {
        let mut fx = make("pitch", RATE, 1).unwrap();
        let src = sine(440.0, 0.5, 0.1, 1);
        let mut v = src.clone();
        fx.process(&mut v);
        assert_eq!(v, src);
    }

    #[test]
    fn tape_stop_goes_silent_then_comes_back() {
        let mut fx = with("tape-stop", 1, &[("stop", 1.0), ("slow_down", 200.0), ("speed_up", 100.0)]);
        let mut v = sine(300.0, 0.5, 0.5, 1);
        fx.process(&mut v);
        assert!(peak(&v[v.len() - 2000..]) < 1e-3);
        fx.set(&{
            let mut p = catalogue::find("tape-stop").unwrap().defaults();
            p[0] = 0.0;
            p[2] = 100.0;
            p
        });
        let src = sine(300.0, 0.5, 0.5, 1);
        let mut v = src.clone();
        fx.process(&mut v);
        let n = v.len();
        assert_eq!(&v[n - 1000..], &src[n - 1000..]);
    }

    #[test]
    fn censor_bleeps_over_silence_and_passes_voice_when_mix_is_zero() {
        let mut fx = Censor::new(48000.0, 2);
        fx.set(&[1000.0, 0.0, 100.0]);
        let mut buf = vec![0.0f32; 48000 * 2];
        fx.process(&mut buf);
        let peak = buf[48000..].iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.9 && peak <= 1.0, "bleep peak {peak}");

        let mut fx = Censor::new(48000.0, 2);
        fx.set(&[1000.0, 0.0, 0.0]);
        let mut buf = vec![0.25f32; 4800 * 2];
        fx.process(&mut buf);
        assert!(buf.iter().all(|v| (*v - 0.25).abs() < 1e-6));
    }

    #[test]
    fn every_effect_stays_finite_on_harsh_input() {
        for k in KINDS {
            for ch in [1usize, 2, 6] {
                let mut fx = make(k.id, RATE, ch).unwrap();
                // Push every switch on and every number to both ends.
                for end in [0.0f32, 1.0] {
                    let p: Vec<f32> = k.params.iter().map(|q| q.min + (q.max - q.min) * end).collect();
                    fx.set(&p);
                    let mut v = sine(1234.0, 1.0, 0.25, ch);
                    for (i, x) in v.iter_mut().enumerate() {
                        if i % 997 == 0 {
                            *x = 4.0;
                        }
                    }
                    fx.process(&mut v);
                    assert!(v.iter().all(|x| x.is_finite()), "{} went non-finite with {ch} ch at end {end}", k.id);
                    let mut silent = vec![0f32; 4800 * ch];
                    fx.process(&mut silent);
                    assert!(silent.iter().all(|x| x.is_finite()), "{} broke on silence", k.id);
                }
            }
        }
    }

    #[test]
    fn resonator_rings_at_its_base_and_decays() {
        let mut fx = with(
            "resonator",
            1,
            &[("freq", 220.0), ("harmonics", 4.0), ("decay", 1000.0), ("voices", 1.0), ("detune", 0.0), ("wobble", 0.0)],
        );
        let mut v = vec![0.0f32; (RATE * 0.75) as usize];
        v[0] = 1.0;
        fx.process(&mut v);
        let early = tone_power(&v[2400..7200], 220.0);
        let off = tone_power(&v[2400..7200], 310.0);
        assert!(early > off * 20.0, "the energy sits at the base tone: {early} vs {off}");
        let late = tone_power(&v[24000..28800], 220.0);
        assert!(late * 8.0 < early, "the ring fades: {early} then {late}");
    }

    #[test]
    fn resonator_keeps_ringing_through_a_knob_change() {
        let mut fx = with("resonator", 1, &[("freq", 220.0), ("harmonics", 4.0), ("decay", 2000.0), ("wobble", 0.0)]);
        let mut v = vec![0.0f32; 4800];
        v[0] = 1.0;
        fx.process(&mut v);
        let k = catalogue::find("resonator").unwrap();
        let mut p = k.defaults();
        for (name, val) in [("freq", 220.0), ("harmonics", 4.0), ("decay", 2000.0), ("wobble", 0.0), ("mix", 90.0)] {
            p[k.params.iter().position(|q| q.id == name).unwrap()] = val;
        }
        fx.set(&p);
        let mut w = vec![0.0f32; 4800];
        fx.process(&mut w);
        assert!(peak(&w) > peak(&v[2400..]) * 0.3, "the ring went on after the change: {} then {}", peak(&v[2400..]), peak(&w));
    }

    #[test]
    fn resonator_full_scale_stays_well_under_clipping() {
        // A full-scale hit into a wide, long bank rings far below clipping.
        let mut fx = with("resonator", 2, &[("freq", 220.0), ("harmonics", 256.0), ("voices", 4.0), ("decay", 10000.0)]);
        let mut v = vec![0.0f32; 48000 * 2];
        v[0] = 1.0;
        v[1] = 1.0;
        fx.process(&mut v);
        let hit = peak(&v);
        assert!(hit > 0.00001, "it should still ring: {hit}");
        assert!(hit < 0.1, "a full-scale hit came back at {hit}");
        // A sustained tone just off the bank's one partial is held in hand.
        let mut fx = with("resonator", 2, &[("freq", 470.0), ("harmonics", 1.0), ("detune", 0.0)]);
        let mut v = sine(440.0, 1.0, 0.5, 2);
        fx.process(&mut v);
        let held = peak(&v[v.len() / 2..]);
        assert!(held < 1.0, "an off-tone input came back at {held}");
    }

    #[test]
    fn auto_filter_filters_sweeps_and_passes_dry_at_zero_mix() {
        assert_eq!(catalogue::find("auto-filter").unwrap().group, "Tools");
        let src = sine(440.0, 0.5, 0.25, 2);
        let mut v = src.clone();
        with("auto-filter", 2, &[]).process(&mut v);
        assert!(v.iter().all(|x| x.is_finite()), "auto filter went non-finite");
        assert!(peak(&v) > 0.05 && peak(&v) <= 2.0, "filtered peak {}", peak(&v));
        assert!(v.iter().zip(&src).any(|(a, b)| (a - b).abs() > 1e-3), "the filter changed nothing");
        // Full resonance with a fast, wide sweep stays bounded.
        let mut v = src.clone();
        with("auto-filter", 2, &[("resonance", 100.0), ("lfo_rate", 5.0), ("lfo_amount", 100.0), ("env_amount", 100.0)]).process(&mut v);
        assert!(v.iter().all(|x| x.is_finite()), "sweeping at full resonance went non-finite");
        assert!(peak(&v) > 0.05 && peak(&v) <= 2.0, "sweeping peak {}", peak(&v));
        // Mix 0 is the plain input.
        let mut v = src.clone();
        with("auto-filter", 2, &[("mix", 0.0)]).process(&mut v);
        assert_eq!(v, src, "mix 0 must return the dry input");
    }

    #[test]
    fn echo_repeats_ping_pongs_and_freeze_holds_the_tail() {
        assert_eq!(catalogue::find("echo").unwrap().group, "Tools");
        let src = sine(440.0, 0.5, 0.5, 2);
        let mut v = src.clone();
        with("echo", 2, &[]).process(&mut v);
        assert!(v.iter().all(|x| x.is_finite()), "echo went non-finite");
        assert!(peak(&v) > 0.05 && peak(&v) <= 2.0, "echo peak {}", peak(&v));
        // A left-only hit bounces to the right after one repeat time.
        let mut hit = vec![0.0f32; 2 * 4800];
        hit[0] = 0.8;
        with("echo", 2, &[("time", 50.0), ("feedback", 35.0)]).process(&mut hit);
        let window: Vec<f32> = hit[2 * 2400..2 * 2600].chunks(2).map(|f| f[1]).collect();
        let right = peak(&window);
        assert!(right > 0.1, "ping-pong repeat never reached the right side: {right}");
        // Mix 0 is the plain input.
        let mut v = src.clone();
        with("echo", 2, &[("mix", 0.0)]).process(&mut v);
        assert_eq!(v, src, "mix 0 must return the dry input");
        // Freeze: feed a burst, freeze, then silence keeps ringing.
        let k = catalogue::find("echo").unwrap();
        let mut p = k.defaults();
        p[k.index("time").unwrap()] = 50.0;
        let mut fx = make("echo", RATE, 1).unwrap();
        fx.set(&p);
        let mut burst = sine(440.0, 0.5, 0.1, 1);
        fx.process(&mut burst);
        p[k.index("freeze").unwrap()] = 1.0;
        fx.set(&p);
        let mut tail = vec![0.0f32; 4800];
        fx.process(&mut tail);
        assert!(tail.iter().all(|x| x.is_finite()), "frozen echo went non-finite");
        assert!(peak(&tail[tail.len() - 1200..]) > 0.02, "frozen tail died away: {}", peak(&tail[tail.len() - 1200..]));
        assert!(peak(&tail) <= 2.0, "frozen tail peak {}", peak(&tail));
    }

    #[test]
    fn repeat_slice_ms_syncs_clamps_and_passes_through() {
        let near = |got: f32, want: f32| assert!((got - want).abs() < 1e-3, "got {got} want {want}");
        // Synced off: the Slice length setting, untouched.
        near(repeat_slice_ms(false, 3, 250.0, 120.0, 2500.0), 250.0);
        near(repeat_slice_ms(false, 9, 123.0, 60.0, 2500.0), 123.0);
        // Synced: the chosen part of a bar at the tempo.
        near(repeat_slice_ms(true, 3, 250.0, 120.0, 2500.0), 500.0);
        near(repeat_slice_ms(true, 3, 250.0, 60.0, 2500.0), 1000.0);
        near(repeat_slice_ms(true, 0, 250.0, 120.0, 2500.0), 125.0);
        near(repeat_slice_ms(true, 7, 250.0, 120.0, 2500.0), 2000.0);
        // Never longer than the ring it repeats from.
        near(repeat_slice_ms(true, 9, 250.0, 30.0, 2500.0), 2500.0);
        near(repeat_slice_ms(true, 3, 250.0, 60.0, 800.0), 800.0);
    }

    #[test]
    fn echo_time_ms_syncs_dotted_clamps_and_passes_through() {
        let near = |got: f32, want: f32| assert!((got - want).abs() < 1e-3, "got {got} want {want}");
        // Synced off: the Time knob, untouched.
        near(echo_time_ms(false, 1, 375.0, 120.0, 4000.0), 375.0);
        near(echo_time_ms(false, 0, 999.0, 30.0, 4000.0), 999.0);
        // Synced: the chosen division of a bar at the tempo.
        near(echo_time_ms(true, 0, 375.0, 120.0, 4000.0), 1000.0);
        near(echo_time_ms(true, 1, 375.0, 60.0, 4000.0), 1000.0);
        near(echo_time_ms(true, 2, 375.0, 120.0, 4000.0), 750.0);
        near(echo_time_ms(true, 4, 375.0, 120.0, 4000.0), 375.0);
        near(echo_time_ms(true, 5, 375.0, 120.0, 4000.0), 125.0);
        // A 1/2 note at 30 BPM is 4000 ms: it fits the sized ring, and a
        // smaller ring still clamps it.
        near(echo_time_ms(true, 0, 375.0, 30.0, 4000.0), 4000.0);
        near(echo_time_ms(true, 0, 375.0, 30.0, 2000.0), 2000.0);
    }

    #[test]
    fn chorus_ensemble_thickens_and_passes_dry_at_zero_mix() {
        assert_eq!(catalogue::find("chorus-ensemble").unwrap().group, "Fun");
        let src = sine(440.0, 0.5, 0.5, 2);
        let mut v = src.clone();
        with("chorus-ensemble", 2, &[]).process(&mut v);
        assert!(v.iter().all(|x| x.is_finite()), "chorus went non-finite");
        assert!(peak(&v) > 0.05 && peak(&v) <= 2.0, "chorus peak {}", peak(&v));
        assert!(v[v.len() / 2..].iter().zip(&src[src.len() / 2..]).any(|(a, b)| (a - b).abs() > 1e-3), "no wobbling copies heard");
        // Every voice count works.
        for voices in [0.0, 1.0, 2.0] {
            let mut w = sine(330.0, 0.5, 0.1, 1);
            with("chorus-ensemble", 1, &[("voices", voices), ("feedback", 80.0)]).process(&mut w);
            assert!(w.iter().all(|x| x.is_finite()), "chorus with voices {voices} went non-finite");
            assert!(peak(&w) > 0.05, "chorus with voices {voices} is silent");
        }
        let mut v = src.clone();
        with("chorus-ensemble", 2, &[("mix", 0.0)]).process(&mut v);
        assert_eq!(v, src, "mix 0 must return the dry input");
    }

    #[test]
    fn phaser_and_flanger_both_swoosh_and_pass_dry_at_zero_mix() {
        let k = catalogue::find("phaser-flanger").unwrap();
        assert_eq!(k.group, "Fun");
        // The default mode is Flanger (pick index 1), as in Live's order.
        assert_eq!(k.params[k.index("mode").unwrap()].def, 1.0);
        let src = sine(440.0, 0.5, 0.5, 2);
        for mode in [0.0, 1.0] {
            let mut v = src.clone();
            with("phaser-flanger", 2, &[("mode", mode)]).process(&mut v);
            assert!(v.iter().all(|x| x.is_finite()), "mode {mode} went non-finite");
            assert!(peak(&v) > 0.05 && peak(&v) <= 2.0, "mode {mode} peak {}", peak(&v));
            assert!(v[v.len() / 2..].iter().zip(&src[src.len() / 2..]).any(|(a, b)| (a - b).abs() > 1e-3), "mode {mode} changed nothing");
            let mut dry = src.clone();
            with("phaser-flanger", 2, &[("mode", mode), ("mix", 0.0)]).process(&mut dry);
            assert_eq!(dry, src, "mode {mode} at mix 0 must return the dry input");
        }
        // High feedback in phaser mode rings but stays bounded.
        let mut v = sine(440.0, 0.5, 0.25, 1);
        with("phaser-flanger", 1, &[("mode", 0.0), ("feedback", 95.0), ("rate", 2.0)]).process(&mut v);
        assert!(v.iter().all(|x| x.is_finite()), "phaser at high feedback went non-finite");
        assert!(peak(&v) <= 2.0, "phaser at high feedback peak {}", peak(&v));
    }

    #[test]
    fn compressor_ducks_from_sidechain_not_own() {
        // The compressor's own sound is quiet (0.01) and would not duck at all;
        // the loud sidechain (1.0) must do the ducking on its own.
        let mut fx = with("tube-compressor", 2, &[("threshold", -20.0), ("ratio", 4.0), ("warmth", 0.0), ("makeup", 0.0), ("attack", 1.0)]);
        fx.set_sidechain(&vec![1.0f32; 4800 * 2]);
        let mut v = vec![0.01f32; 4800 * 2];
        fx.process(&mut v);
        let tail = peak(&v[v.len() / 2..]);
        assert!(tail < 0.005, "loud sidechain ducked the quiet own sound to {tail}");
        assert!(fx.reduction() > 10.0, "reduction meter should read the ducking: {}", fx.reduction());
        // A silent (but present) sidechain never ducks, however loud the own
        // sound is: falling back on silence would duck here.
        let mut fx = with("tube-compressor", 2, &[("threshold", -20.0), ("ratio", 4.0), ("warmth", 0.0), ("makeup", 0.0), ("attack", 1.0)]);
        fx.set_sidechain(&vec![0.0f32; 4800 * 2]);
        let mut v = vec![0.5f32; 4800 * 2];
        fx.process(&mut v);
        let tail = peak(&v[v.len() / 2..]);
        assert!(tail > 0.45, "silent sidechain left the loud own sound alone: {tail}");
    }

    #[test]
    fn compressor_without_sidechain_is_unchanged() {
        // No sidechain handed over at all, and an empty one, both behave
        // exactly as the compressor always has (its own signal).
        let src = sine(500.0, 0.5, 0.25, 2);
        let mut a = src.clone();
        with("tube-compressor", 2, &[("threshold", -20.0), ("ratio", 4.0), ("warmth", 0.0), ("makeup", 0.0)]).process(&mut a);
        let mut fx = with("tube-compressor", 2, &[("threshold", -20.0), ("ratio", 4.0), ("warmth", 0.0), ("makeup", 0.0)]);
        fx.set_sidechain(&[]);
        let mut b = src.clone();
        fx.process(&mut b);
        assert_eq!(a, b, "an empty sidechain must be bit-identical to no sidechain");
    }

    #[test]
    fn gate_opens_from_sidechain_only() {
        let params = [("open", -40.0), ("floor", -90.0), ("attack", 0.1), ("hold", 0.0), ("release", 20.0)];
        // Own sound is steady; only the sidechain changes.
        let mut fx = with("gate", 1, &params);
        fx.set_sidechain(&vec![0.5f32; 4800]);
        let mut v = vec![0.25f32; 4800];
        fx.process(&mut v);
        assert!(peak(&v[2400..]) > 0.2, "loud sidechain opened the gate: {}", peak(&v[2400..]));
        let mut fx = with("gate", 1, &params);
        fx.set_sidechain(&vec![0.0f32; 4800]);
        let mut v = vec![0.25f32; 4800];
        fx.process(&mut v);
        assert!(peak(&v[2400..]) < 1e-3, "silent sidechain kept the gate shut: {}", peak(&v[2400..]));
    }

    #[test]
    fn gate_flip_inverts() {
        let params = [("open", -40.0), ("floor", -90.0), ("attack", 0.1), ("hold", 0.0), ("release", 20.0), ("flip", 1.0)];
        let mut fx = with("gate", 1, &params);
        fx.set_sidechain(&vec![0.5f32; 4800]);
        let mut v = vec![0.25f32; 4800];
        fx.process(&mut v);
        assert!(peak(&v[2400..]) < 1e-3, "flipped gate closed on a loud sidechain: {}", peak(&v[2400..]));
        let mut fx = with("gate", 1, &params);
        fx.set_sidechain(&vec![0.0f32; 4800]);
        let mut v = vec![0.25f32; 4800];
        fx.process(&mut v);
        assert!(peak(&v[2400..]) > 0.2, "flipped gate opened on a silent sidechain: {}", peak(&v[2400..]));
    }

    #[test]
    fn gate_lookahead_delays_audio_but_not_decision() {
        // 5 ms at 48 kHz is 240 frames. The sidechain shouts at frame 0 only:
        // the first 240 frames of sound are the ring's silence, and the frame
        // that emerges first is already well opened (attack is a slow 5 ms,
        // so a decision made at emergence would still be nearly shut).
        let mut fx = with("gate", 1, &[("open", -40.0), ("attack", 5.0), ("hold", 500.0), ("release", 20.0), ("floor", -90.0), ("lookahead", 5.0)]);
        let mut sc = vec![0.0f32; 4800];
        sc[0] = 1.0;
        fx.set_sidechain(&sc);
        let mut v = vec![0.25f32; 4800];
        fx.process(&mut v);
        assert!(v[..240].iter().all(|x| *x == 0.0), "the first 240 frames waited in the ring");
        assert!(v[240] > 0.1, "the first sound through is already open: {}", v[240]);
        assert!(v[239] == 0.0 && v[241] > v[240], "sound emerges at frame 240 and keeps opening");
    }

    #[test]
    fn lookahead_latency_matches_the_impulse_lag() {
        // Gate at 5 ms: the ring holds the sound exactly `look` frames, and
        // the reported latency is that same number.
        let mut fx = with("gate", 1, &[("open", -40.0), ("attack", 0.0), ("hold", 500.0), ("release", 20.0), ("floor", -90.0), ("lookahead", 5.0)]);
        assert_eq!(fx.latency_samples(), 240, "5 ms at 48 kHz is 240 frames");
        let mut sc = vec![0.0f32; 4800];
        sc[0] = 1.0;
        fx.set_sidechain(&sc);
        let mut v = vec![0.0f32; 4800];
        v[0] = 0.25;
        fx.process(&mut v);
        assert!(v[..240].iter().all(|x| *x == 0.0), "nothing emerges before frame 240");
        assert!(v[240] > 0.1, "the impulse emerges at frame 240: {}", v[240]);

        // Limiter: the ring reads a slot back before overwriting it, so a
        // frame waits look + 1 frames, at lookahead 0 just as at 2 ms. The
        // reported latency must be the measured lag either way.
        for (ms, lag) in [(0.0f32, 1u32), (2.0, 97)] {
            let mut fx = with("limiter", 1, &[("push", 0.0), ("ceiling", -1.0), ("lookahead", ms)]);
            assert_eq!(fx.latency_samples(), lag, "limiter at {ms} ms lookahead reports {lag}");
            let mut v = vec![0.0f32; 4800];
            v[0] = 0.5;
            fx.process(&mut v);
            let at = v.iter().position(|x| *x != 0.0).expect("the impulse emerges");
            assert_eq!(at, lag as usize, "limiter at {ms} ms: impulse emerges at {at}, not {lag}");
            assert!(v[lag as usize] > 0.4, "the impulse passes at full level: {}", v[lag as usize]);
        }

        // Everything else holds the sound back by nothing.
        let vol = with("volume", 1, &[]);
        assert_eq!(vol.latency_samples(), 0);
    }

    #[test]
    fn short_sidechain_falls_back() {
        // A sidechain half the block's length: frames past its end listen to
        // the effect's own (loud) sound again. No panic, no NaN.
        let mut fx = with("tube-compressor", 2, &[("threshold", -20.0), ("ratio", 4.0), ("warmth", 0.0), ("makeup", 0.0), ("attack", 1.0), ("release", 10.0)]);
        fx.set_sidechain(&vec![1.0f32; 4800]);
        let mut v = vec![0.5f32; 4800 * 2];
        fx.process(&mut v);
        assert!(v.iter().all(|x| x.is_finite()), "short sidechain stayed finite");
        let tail = peak(&v[v.len() / 2..]);
        assert!(tail > 0.05 && tail < 0.3, "past the sidechain's end the loud own sound ducks it to {tail}");
    }

    #[test]
    fn repeat_and_looper_lengths_follow_the_settings() {
        // Buffers are sized at construction from the pushed settings.
        set_repeat_history_ms(4000);
        set_looper_max_ms(45000);
        assert_eq!(Repeat::new(10.0, 1).len, 40);
        assert_eq!(Looper::new(10.0, 1).cap, 450);
        set_repeat_history_ms(2500);
        set_looper_max_ms(20000);
    }

    #[test]
    fn limiter_auto_release_never_passes_ceiling_and_deep_recovers_slower() {
        // Auto release only lengthens the release, so the ceiling still
        // holds at the widest Push with a spike in the sound.
        let mut fx = with("limiter", 2, &[("ceiling", -3.0), ("push", 36.0), ("lookahead", 2.0), ("release", 1.0), ("auto", 1.0)]);
        let mut v = sine(200.0, 0.9, 0.5, 2);
        v[9_000] = 1.0;
        v[9_001] = -1.0;
        fx.process(&mut v);
        assert!(peak(&v) <= db(-3.0) + 1e-4, "auto peak {}", peak(&v));
        // Deep vs shallow: a loud burst, then the same 50 ms of quiet sound.
        let run = |amp: f32, auto: f32| {
            let mut fx = with("limiter", 1, &[("ceiling", -20.0), ("push", 0.0), ("lookahead", 0.0), ("release", 50.0), ("auto", auto)]);
            let mut burst = sine(200.0, amp, 0.1, 1);
            fx.process(&mut burst);
            let cut = fx.reduction();
            let mut rec = vec![0.05f32; 2400];
            fx.process(&mut rec);
            (cut, fx.reduction())
        };
        let (deep_cut, deep_after) = run(1.0, 1.0);
        let (_, shallow_after) = run(db(-18.0), 1.0);
        let (_, deep_fixed_after) = run(1.0, 0.0);
        assert!(deep_cut > 15.0, "the deep burst cut {deep_cut} dB");
        assert!(deep_after > shallow_after + 4.0, "deep still {deep_after} dB down after 50 ms, shallow {shallow_after}");
        assert!(deep_after > deep_fixed_after + 2.0, "auto deep {deep_after} vs fixed {deep_fixed_after}");
    }

    #[test]
    fn reverb_input_cuts_and_decay_keep_default_sound_and_bite() {
        // Defaults (input filters off, decay at its reference length) are
        // bit-identical to an old six-setting save, and the tail still rings.
        let src = sine(440.0, 0.5, 0.5, 2);
        let mut a = src.clone();
        with("reverb", 2, &[]).process(&mut a);
        let k = catalogue::find("reverb").unwrap();
        let mut old = make("reverb", RATE, 2).unwrap();
        old.set(&k.defaults()[..6]);
        let mut b = src.clone();
        old.process(&mut b);
        assert_eq!(a, b, "default reverb changed for old saves");
        assert!(a.iter().all(|x| x.is_finite()) && peak(&a) > 0.05, "default reverb silent or broken");
        // A 500 Hz input cut starves the tank of a 100 Hz tone.
        let wet = |set: &[(&str, f32)]| {
            let mut v = sine(100.0, 0.5, 0.5, 1);
            with("reverb", 1, set).process(&mut v);
            tone_power(&v[v.len() * 3 / 4..], 100.0)
        };
        let off = wet(&[("mix", 100.0)]);
        let cut = wet(&[("mix", 100.0), ("in_low", 500.0)]);
        assert!(off > 0.0 && cut < off * 0.25, "low cut {cut} vs off {off}");
        // And a 1000 Hz input cut starves it of an 8 kHz tone.
        let wet_hi = |set: &[(&str, f32)]| {
            let mut v = sine(8000.0, 0.5, 0.5, 1);
            with("reverb", 1, set).process(&mut v);
            tone_power(&v[v.len() * 3 / 4..], 8000.0)
        };
        let off_hi = wet_hi(&[("mix", 100.0)]);
        let cut_hi = wet_hi(&[("mix", 100.0), ("in_high", 1000.0)]);
        assert!(off_hi > 0.0 && cut_hi < off_hi * 0.25, "high cut {cut_hi} vs off {off_hi}");
        // Decay: a short tail is long gone where a long one still rings.
        let tail = |decay: f32| {
            let mut v = vec![0.0f32; 96_000];
            v[..4800].copy_from_slice(&sine(440.0, 0.5, 0.1, 1));
            with("reverb", 1, &[("mix", 100.0), ("decay", decay)]).process(&mut v);
            assert!(v.iter().all(|x| x.is_finite()), "reverb decay {decay} went non-finite");
            tone_power(&v[57_600..67_200], 440.0)
        };
        let (short, long) = (tail(0.3), tail(6.0));
        assert!(long > short * 20.0 + 1e-9, "decay tail {short} vs {long}");
    }

    #[test]
    fn eq8_output_gain_and_48db_slopes() {
        // Output gain after the bands: -6.02 dB halves a steady tone.
        let mut v = sine(440.0, 0.5, 0.25, 1);
        with("eq8", 1, &[("out", -6.0206)]).process(&mut v);
        let out_peak = peak(&v[v.len() / 2..]);
        assert!((out_peak - 0.25).abs() < 0.01, "out peak {out_peak}");
        // Old 40-setting saves (no Output, no routing) are bit-identical to
        // today's defaults.
        let src = sine(330.0, 0.5, 0.25, 2);
        let mut a = src.clone();
        with("eq8", 2, &[]).process(&mut a);
        let k = catalogue::find("eq8").unwrap();
        let mut old = make("eq8", RATE, 2).unwrap();
        old.set(&k.defaults()[..40]);
        let mut b = src.clone();
        old.process(&mut b);
        assert_eq!(a, b, "default eq8 changed for old saves");
        // 48 dB slopes cut far deeper than 24, which cuts deeper than 12.
        let hp = |shape: f32| {
            let mut v = sine(100.0, 0.5, 0.3, 1);
            with("eq8", 1, &[("b1on", 1.0), ("b1type", shape), ("b1freq", 1000.0), ("b1q", 0.707)]).process(&mut v);
            peak(&v[v.len() / 2..])
        };
        let (hp12, hp24, hp48) = (hp(0.0), hp(1.0), hp(8.0));
        assert!(hp12 > hp24 * 10.0 && hp24 < 0.001, "12 dB {hp12}, 24 dB {hp24}");
        // Measured hp48/hp24 is about 0.14, not the textbook 1e-4: the last
        // stages work on differences of near-full-scale terms, so f32
        // cancellation floors the residue around 1e-5 absolute here.
        assert!(hp48 < hp24 * 0.25 && hp48 < 0.0001, "48 dB {hp48} vs 24 dB {hp24}");
        let mut v = sine(10_000.0, 0.5, 0.3, 1);
        with("eq8", 1, &[("b1on", 1.0), ("b1type", 9.0), ("b1freq", 1000.0), ("b1q", 0.707)]).process(&mut v);
        let lp_peak = peak(&v[v.len() / 2..]);
        assert!(lp_peak < 0.001, "low pass 48 left {lp_peak}");
    }

    #[test]
    fn eq8_draws_what_it_does() {
        // The window draws the curve from `etcher_fx::eq`; it has to be this filter's.
        for shape in 0..10 {
            for (hz, gain, q) in [(80.0, -12.0, 0.4), (1000.0, 6.0, 0.707), (3400.0, 15.0, 5.0), (15_000.0, -6.0, 1.0)] {
                let mut e = Eq8Fx::new(RATE, 1);
                e.build(true, shape as f32, hz, gain, q, 0);
                let drawn = etcher_fx::eq::Curve::new(&etcher_fx::eq::Band { shape, hz, gain, q }, RATE);
                for f in [150.0, 500.0, 1200.0, 5000.0, 12_000.0] {
                    let real: f32 = e.sections[0][..e.count[0]].iter().map(|b| b.response_db(f, RATE)).sum();
                    let d = drawn.db(f);
                    // Past -60 dB the real filter's rounding shows; nobody hears or sees it.
                    assert!((real - d).abs() < 0.2 || real.max(d) < -60.0, "shape {shape} at {hz} Hz, asked {f} Hz: {real} against {d}");
                }
            }
        }
    }

    #[test]
    fn eq8_per_band_routes_and_q20_stays_finite() {
        // One high-pass band at 1000 Hz; a 200 Hz tone in both ears, or one.
        let run = |route: f32, both: bool| {
            let mut v = sine(200.0, 0.5, 0.25, 2);
            if !both {
                for f in v.chunks_exact_mut(2) {
                    f[1] = 0.0;
                }
            }
            with("eq8", 2, &[("b1on", 1.0), ("b1type", 0.0), ("b1freq", 1000.0), ("b1q", 0.707), ("b1route", route)]).process(&mut v);
            let l: Vec<f32> = v.chunks(2).map(|f| f[0]).collect();
            let r: Vec<f32> = v.chunks(2).map(|f| f[1]).collect();
            (peak(&l[l.len() / 2..]), peak(&r[r.len() / 2..]))
        };
        let (l, r) = run(0.0, true);
        assert!(l < 0.05 && r < 0.05, "stereo cuts both: {l} {r}");
        let (l, r) = run(1.0, true);
        assert!(l < 0.05 && r > 0.45, "left only: {l} {r}");
        let (l, r) = run(2.0, true);
        assert!(r < 0.05 && l > 0.45, "right only: {l} {r}");
        // Mid cuts the middle: identical ears are all middle, so both fall.
        let (l, r) = run(3.0, true);
        assert!(l < 0.05 && r < 0.05, "mid on identical ears: {l} {r}");
        // Side leaves identical ears alone (their side is silence)...
        let (l, r) = run(4.0, true);
        assert!(l > 0.45 && r > 0.45, "side on identical ears: {l} {r}");
        // ...and a left-only tone is half middle, half side: cutting the
        // middle keeps the side, putting its mirror image in the right ear.
        let (l, r) = run(3.0, false);
        assert!(r > 0.15 && l > 0.15 && l < 0.35, "mid keeps the side: {l} {r}");
        let (l, r) = run(4.0, false);
        assert!(l > 0.15 && l < 0.35 && r > 0.15, "side keeps the middle: {l} {r}");
        // Q 20 at the extremes stays finite (the catalogue-wide harsh test
        // covers the ranges; this hits bell and notch at full Q directly).
        let mut fx = with(
            "eq8",
            2,
            &[
                ("b1on", 1.0), ("b1type", 3.0), ("b1freq", 1000.0), ("b1gain", 15.0), ("b1q", 20.0),
                ("b2on", 1.0), ("b2type", 4.0), ("b2freq", 3000.0), ("b2q", 20.0),
                ("b5on", 1.0), ("b5type", 8.0), ("b5freq", 100.0), ("b5q", 20.0),
                ("b6on", 1.0), ("b6type", 9.0), ("b6freq", 10000.0), ("b6q", 20.0),
                ("out", 12.0),
            ],
        );
        let mut v = sine(1234.0, 1.0, 0.25, 2);
        for (i, x) in v.iter_mut().enumerate() {
            if i % 997 == 0 {
                *x = 4.0;
            }
        }
        fx.process(&mut v);
        assert!(v.iter().all(|x| x.is_finite()), "q20 went non-finite");
    }

    #[test]
    fn repeat_synced_one_bar_repeats_a_full_bar() {
        // H1: a synced 1-bar slice at 120 BPM is 2000 ms = 96000 frames.
        // The held slice used to cap at half the 2.5 s ring (60000 frames),
        // so long intervals repeated at the wrong tempo.
        set_tempo_bpm(120);
        let mut fx = Repeat::new(RATE, 1);
        let k = catalogue::find("repeat").unwrap();
        let mut p = k.defaults();
        p[k.index("repeat").unwrap()] = 1.0;
        p[k.index("sync").unwrap()] = 1.0;
        p[k.index("interval").unwrap()] = 7.0;
        p[k.index("fade").unwrap()] = 0.0;
        fx.set(&p);
        assert_eq!(fx.slice, 96_000, "1 bar at 120 BPM");
        let src = ramp(120_000);
        fx.listen(&src);
        let mut b = vec![0.0f32; 96_000 + 1024];
        fx.process(&mut b);
        // Past the 5 ms blend and 2 ms edge, the held slice starts at
        // src[24001] (the press frame itself is written to the ring just
        // before the grab, so it is the slice's last frame); a full bar
        // later it starts there again.
        assert!((b[480] - src[24_001 + 480]).abs() < 1e-6, "first repeat start: {}", b[480]);
        assert!((b[96_000 + 480] - src[24_001 + 480]).abs() < 1e-6, "second repeat start: {}", b[96_000 + 480]);
    }

    #[test]
    fn tube_warmth_keeps_quiet_level() {
        // M1: warmth normalised by the bias slope, so a quiet signal passes
        // at unity however high Warmth is (it was ~-10 dB at 100%).
        assert!((tube(0.001, 6.0) / 0.001 - 1.0).abs() < 0.05, "small-signal slope {}", tube(0.001, 6.0) / 0.001);
        let run = |warmth: f32| {
            let mut fx = with("tube-compressor", 1, &[("threshold", 0.0), ("makeup", 0.0), ("warmth", warmth)]);
            let mut v = sine(500.0, 0.01, 0.5, 1);
            fx.process(&mut v);
            peak(&v[v.len() / 2..])
        };
        let (cold, warm) = (run(0.0), run(100.0));
        assert!((to_db(warm) - to_db(cold)).abs() < 1.0, "warmth 100 at {warm} vs warmth 0 at {cold}");
    }

    #[test]
    fn eq8_cascades_are_minus_3db_at_the_labelled_frequency() {
        // M3: 24/48 dB cascades are Butterworth-staggered, so the labelled
        // frequency is the -3 dB point (was -6 / -12 dB at q = 0.7071).
        for shape in [1.0f32, 7.0, 8.0, 9.0] {
            let mut fx = Eq8Fx::new(RATE, 1);
            let k = catalogue::find("eq8").unwrap();
            let mut p = k.defaults();
            p[0] = 1.0;
            p[1] = shape;
            p[2] = 1000.0;
            p[4] = 0.7071;
            fx.set(&p);
            let sum: f32 = (0..fx.count[0]).map(|s| fx.sections[0][s].response_db(1000.0, RATE)).sum();
            assert!((sum + 3.0).abs() < 0.5, "shape {shape} at its frequency: {sum} dB");
        }
    }

    #[test]
    fn shelf_q_shapes_the_shelf() {
        // M4: the same shelf at different Q differs either side of the
        // corner (at the corner itself a shelf is always half its gain).
        let gentle = Biquad::lowshelf(1000.0, 12.0, 0.5, RATE);
        let keen = Biquad::lowshelf(1000.0, 12.0, 6.0, RATE);
        assert!((keen.response_db(500.0, RATE) - gentle.response_db(500.0, RATE)).abs() > 2.0, "low shelf Q at 500 Hz: {} vs {}", gentle.response_db(500.0, RATE), keen.response_db(500.0, RATE));
        let gentle = Biquad::highshelf(1000.0, 12.0, 0.5, RATE);
        let keen = Biquad::highshelf(1000.0, 12.0, 6.0, RATE);
        assert!((keen.response_db(2000.0, RATE) - gentle.response_db(2000.0, RATE)).abs() > 2.0, "high shelf Q at 2 kHz: {} vs {}", gentle.response_db(2000.0, RATE), keen.response_db(2000.0, RATE));
        for f in [100.0, 1000.0, 10_000.0] {
            assert!(gentle.response_db(f, RATE).is_finite() && keen.response_db(f, RATE).is_finite(), "shelf went non-finite at {f}");
        }
    }

    #[test]
    fn resonator_hard_driven_bank_is_bounded_and_empty_bank_mixes_to_silence() {
        // M5a: +36 dB into one long-ringing partial on its own frequency
        // used to sum to ~12x full scale; the wet path is soft-limited now.
        let mut fx = with("resonator", 1, &[("freq", 220.0), ("harmonics", 1.0), ("decay", 10000.0), ("input", 36.0), ("mix", 100.0)]);
        let mut v = sine(220.0, 1.0, 1.0, 1);
        fx.process(&mut v);
        assert!(v.iter().all(|x| x.is_finite()), "hard-driven resonator went non-finite");
        assert!(peak(&v) <= 2.0, "hard-driven bank peaked at {}", peak(&v));
        assert!(peak(&v) > 0.5, "the bank should still ring loudly: {}", peak(&v));
        // M5b: base pitch so high no partial fits: at Mix 100% the wet
        // sound is silence, not the dry input; at Mix 0 the dry passes.
        let src = sine(440.0, 0.5, 0.1, 1);
        let mut v = src.clone();
        with("resonator", 1, &[("freq", 8000.0), ("shift", 48.0), ("mix", 100.0)]).process(&mut v);
        assert!(peak(&v) < 1e-6, "empty bank at full mix left {}", peak(&v));
        let mut v = src.clone();
        with("resonator", 1, &[("freq", 8000.0), ("shift", 48.0), ("mix", 0.0)]).process(&mut v);
        assert_eq!(v, src, "empty bank at mix 0 must pass the dry sound");
    }

    #[test]
    fn tape_stop_long_hold_resumes_from_the_oldest_ring_slot() {
        // M6: held stopped for 8 s (past the 6 s ring), the unwrapped
        // counters leave the read head at the lag clamp -- the oldest
        // sound still in the ring -- instead of a frame ahead of the
        // write head on a slot from a ring ago.
        let k0 = catalogue::find("tape-stop").unwrap();
        let mut p0 = k0.defaults();
        p0[0] = 1.0;
        p0[1] = 100.0;
        p0[2] = 100.0;
        let mut fx = TapeStop::new(RATE, 1);
        fx.set(&p0);
        let total = 408_000f32;
        let mut held: Vec<f32> = (0..384_000).map(|i| i as f32 / total).collect();
        fx.process(&mut held);
        assert!(peak(&held[held.len() - 2000..]) < 1e-3, "stopped tape should be silent");
        // Both counters unwrapped: after 8 s the read head sits exactly at
        // the lag clamp (oldest slot in the ring), one frame behind the
        // write counter's next slot -- never ahead of it, as the old
        // modulo/unwrapped pair left it.
        assert_eq!(fx.wp, 384_000, "write counter unwrapped");
        assert_eq!(fx.wp as f64 - fx.rp, (fx.len - 1) as f64, "read head at the oldest ring slot");
        let k = catalogue::find("tape-stop").unwrap();
        let mut p = k.defaults();
        p[0] = 0.0;
        p[1] = 100.0;
        p[2] = 100.0;
        fx.set(&p);
        let live: Vec<f32> = (384_000..408_000).map(|i| i as f32 / total).collect();
        let mut b = live.clone();
        fx.process(&mut b);
        // Early spin-up reads the oldest ring content (ramp ~0.24) at a
        // barely-started speed; reading the newest audio instead would be
        // near the ramp's end (~0.94) at the same speed.
        assert!(peak(&b[..240]) < 0.1, "spin-up replayed stale audio: {}", peak(&b[..240]));
        assert_eq!(&b[b.len() - 1000..], &live[live.len() - 1000..], "spun back up to the live sound");
    }

    #[test]
    fn gate_lookahead_drag_keeps_the_sound_in_the_ring() {
        // M7: changing look-ahead (5 ms -> 1 ms) used to reallocate and
        // zero the ring, inserting a silent gap per drag step.
        let base = |look: f32| {
            let k = catalogue::find("gate").unwrap();
            let mut p = k.defaults();
            for (id, val) in [("open", -40.0), ("attack", 0.1), ("hold", 500.0), ("release", 20.0), ("floor", -90.0), ("lookahead", look)] {
                p[k.index(id).unwrap()] = val;
            }
            p
        };
        let mut fx = make("gate", RATE, 1).unwrap();
        fx.set(&base(5.0));
        let mut a = vec![0.25f32; 4800];
        fx.process(&mut a);
        assert!(peak(&a[a.len() / 2..]) > 0.2, "gate open on the steady sound");
        fx.set(&base(1.0));
        let mut b = vec![0.25f32; 4800];
        fx.process(&mut b);
        assert!(b.iter().all(|&x| x > 0.1), "look change punched a hole: first samples {:?}", &b[..8]);
    }

    #[test]
    fn limiter_lookahead_drag_keeps_the_gain_protection() {
        // M7/L5: a look change used to reset the gain to 1.0 (and zero the
        // ring), leaving moments with no protection beyond the hard clamp.
        let base = |look: f32| {
            let k = catalogue::find("limiter").unwrap();
            let mut p = k.defaults();
            for (id, val) in [("ceiling", -3.0), ("push", 12.0), ("lookahead", look), ("release", 80.0)] {
                p[k.index(id).unwrap()] = val;
            }
            p
        };
        let mut fx = make("limiter", RATE, 1).unwrap();
        fx.set(&base(2.0));
        let mut v = sine(200.0, 0.9, 0.3, 1);
        fx.process(&mut v);
        let red = fx.reduction();
        assert!(red > 3.0, "the burst cut {red} dB");
        fx.set(&base(5.0));
        assert!((fx.reduction() - red).abs() < 1e-3, "look change reset the gain: {red} -> {}", fx.reduction());
        let mut quiet = sine(200.0, 0.05, 0.1, 1);
        fx.process(&mut quiet);
        assert!(peak(&quiet) <= db(-3.0) + 1e-4, "ceiling after the drag: {}", peak(&quiet));
        assert!(peak(&quiet) > 0.01, "sound still passes after the drag: {}", peak(&quiet));
    }

    #[test]
    fn limiter_attack_ramps_instead_of_stepping() {
        // L5: the gain drop spreads over the look-ahead frames. A steady
        // level meeting one pushed spike: consecutive output steps stay
        // tiny (the step used to land in one sample), the spike itself
        // still emerges right at the ceiling, and nothing passes it.
        let mut fx = with("limiter", 1, &[("ceiling", -3.0), ("push", 12.0), ("lookahead", 2.0), ("release", 80.0)]);
        let mut v = vec![0.05f32; 20_000];
        v[10_000] = 1.0;
        fx.process(&mut v);
        assert!(peak(&v) <= db(-3.0) + 1e-4, "peak {}", peak(&v));
        let emerge = 10_000 + 97;
        // Steps between the steady frames the ramp falls on (the spike's
        // own emergence at `emerge` is the signal stepping, not the gain).
        let step = v[10_000..emerge].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(step < 0.02, "gain stepped by {step} in one sample");
        assert!(v[emerge].abs() > 0.65, "spike emerges at {} (ceiling {})", v[emerge].abs(), db(-3.0));
    }

    #[test]
    fn echo_freeze_holds_at_short_delay_times() {
        // M8: freeze feedback is per-second now. At 10 ms the old flat
        // 0.98-per-repeat died to ~2% in 2 s; the frozen tail holds.
        let mut fx = with("echo", 1, &[("time", 10.0), ("feedback", 35.0), ("filter", 16000.0), ("mix", 100.0)]);
        let mut burst = sine(440.0, 0.5, 0.1, 1);
        fx.process(&mut burst);
        let k = catalogue::find("echo").unwrap();
        let mut p = k.defaults();
        for (id, val) in [("time", 10.0), ("filter", 16000.0), ("mix", 100.0), ("freeze", 1.0)] {
            p[k.index(id).unwrap()] = val;
        }
        fx.set(&p);
        let mut tail = vec![0.0f32; 96_000];
        fx.process(&mut tail);
        let (early, late) = (peak(&tail[..9600]), peak(&tail[tail.len() - 9600..]));
        assert!(late > early * 0.5, "frozen tail faded: early {early}, late {late}");
    }

    #[test]
    fn peak_stays_finite_for_a_wide_bell_near_nyquist_at_low_rates() {
        // L1: the sinh argument overflowed f32 at rates <= 32 kHz for a
        // wide bell near Nyquist, giving NaN coefficients via inf/inf.
        for rate in [8000.0f32, 16_000.0, 32_000.0, 44_100.0, RATE, 96_000.0] {
            for freq in [20.0f32, 1000.0, rate * 0.49] {
                for gain in [-15.0f32, 0.0, 15.0] {
                    for oct in [0.05f32, 1.0, 6.67, 10.0] {
                        let b = Biquad::peak(freq, gain, oct, rate);
                        assert!(
                            [b.b0, b.b1, b.b2, b.a1, b.a2].iter().all(|x| x.is_finite()),
                            "peak went non-finite at rate {rate} freq {freq} gain {gain} octaves {oct}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn every_effect_takes_an_empty_setting_slice() {
        // L6: every `set()` reads through the shared `at()` fallback, so a
        // short (here empty) slice takes catalogue defaults instead of
        // panicking, and sounds exactly like the defaults do.
        for k in KINDS {
            let src = sine(440.0, 0.4, 0.05, 2);
            let mut want = src.clone();
            make(k.id, RATE, 2).unwrap().process(&mut want);
            let mut got = src.clone();
            let mut fx = make(k.id, RATE, 2).unwrap();
            fx.set(&[]);
            fx.process(&mut got);
            assert!(got.iter().all(|x| x.is_finite()), "{} broke on an empty slice", k.id);
            assert_eq!(got, want, "{} on an empty slice differs from its defaults", k.id);
        }
    }

    #[test]
    fn eq_band_switched_back_on_does_not_ring_from_stale_state() {
        // M2: a band that was off kept frozen filter state, so switching it
        // back on fed silence into stale registers and thumped. With the
        // state cleared on the rising edge, silence in stays silence out.
        let k = catalogue::find("channel-eq").unwrap();
        let mut fx = with("channel-eq", 1, &[("hp", 1.0)]);
        let mut loud = sine(50.0, 0.9, 0.25, 1);
        fx.process(&mut loud);
        let mut off = k.defaults();
        fx.set(&off);
        let mut hush = vec![0.0f32; 12_000];
        fx.process(&mut hush);
        off[k.index("hp").unwrap()] = 1.0;
        fx.set(&off);
        let mut back_on = vec![0.0f32; 12_000];
        fx.process(&mut back_on);
        assert!(peak(&back_on) < 1e-4, "stale band state rang at {}", peak(&back_on));
    }

    #[test]
    fn distortion_aliasing_stays_down_at_full_drive() {
        // M9: shaping at 1x folds generated harmonics back inharmonic
        // (at 5 kHz in: alias near 3 kHz around 1% of the fundamental's
        // power). The 2x oversampled path keeps it two orders lower.
        let mut fx = with("distortion", 1, &[("drive", 40.0), ("tone", 16_000.0), ("output", 0.0), ("mix", 100.0)]);
        let mut v = sine(5000.0, 0.5, 0.5, 1);
        fx.process(&mut v);
        let tail = &v[12_000..];
        let (fund, alias) = (tone_power(tail, 5000.0), tone_power(tail, 3000.0));
        assert!(fund > 0.0, "no fundamental came through");
        assert!(alias < fund * 0.002, "alias {alias} too close to fundamental {fund}");
    }

    #[test]
    fn distortion_matches_ableton_saturator_digital_clip() {
        // Loud SFX's racks end in Saturator: Digital Clip, 36 dB drive,
        // Soft Clip on, no colour, full band. The old Etcher distortion
        // could only round it off with tanh under a 16 kHz-at-most lowpass.
        let sat = |tone: f32, soft: f32| {
            let mut fx = with("distortion", 1, &[("drive", 36.0), ("tone", tone), ("style", 3.0), ("output", 0.0), ("mix", 100.0), ("soft_clip", soft)]);
            let mut v = sine(1000.0, 0.5, 0.5, 1);
            fx.process(&mut v);
            v
        };
        let open = sat(20_000.0, 0.0);
        let tail = &open[4_800..];
        assert!(peak(tail) <= 1.0 + 1e-6, "digital clip is flat at full scale: {}", peak(tail));
        assert!(peak(tail) > 0.95, "and a 36 dB push reaches it: {}", peak(tail));
        // A clipped 1 kHz sine is a square: odd harmonics fall as 1/n.
        let (h1, h15) = (tone_power(tail, 1000.0), tone_power(tail, 15_000.0));
        assert!(h15 > h1 / 15.0f32.powi(2) * 0.25, "tone all the way up keeps the highs: h15 {h15} vs h1 {h1}");
        let dark = sat(6_000.0, 0.0);
        assert!(tone_power(&dark[4_800..], 15_000.0) < h15 * 0.05, "the old 6 kHz default darkened them");
        let soft = sat(20_000.0, 1.0);
        let p = peak(&soft[4_800..]);
        assert!(p < 0.8 && p > 0.7, "soft clip rounds the full-scale peaks: {p}");
    }

    #[test]
    fn distortion_old_settings_sound_the_same() {
        // A file saved before Digital clip, open tone and Soft clip existed
        // has no soft_clip and a tone of 16 kHz at most: still filtered,
        // still unclipped after Output.
        let mut a = with("distortion", 1, &[("drive", 30.0), ("style", 2.0), ("output", -10.0)]);
        let mut fx = make("distortion", RATE, 1).unwrap();
        fx.set(&[30.0, 6000.0, 2.0, -10.0, 100.0]);
        let (mut x, mut y) = (sine(440.0, 0.5, 0.2, 1), sine(440.0, 0.5, 0.2, 1));
        a.process(&mut x);
        fx.process(&mut y);
        assert_eq!(x, y, "a five-value distortion plays as it always did");
    }

    #[test]
    fn looper_take_closed_with_no_frames_loops_nothing() {
        // L7: closing a take before any frame arrived used to force a
        // 1-frame loop of the previous take's stale first sample.
        let mut fx = make("looper", RATE, 1).unwrap();
        fx.set(&looper_params(&[("capture", 1.0)]));
        let mut take = vec![0.5f32; 4800];
        fx.process(&mut take);
        fx.set(&looper_params(&[]));
        fx.set(&looper_params(&[("clear", 1.0)]));
        fx.set(&looper_params(&[("capture", 1.0)]));
        fx.set(&looper_params(&[]));
        let mut q = vec![0.0f32; 4800];
        fx.process(&mut q);
        assert!(peak(&q) < 1e-6, "zero-frame take looped stale audio at {}", peak(&q));
    }

    /// Busy stereo test sound: three tones under a bursting envelope plus a
    /// little noise, so level, time, filter and stereo knobs all have
    /// something to act on.
    fn busy(secs: f32) -> Vec<f32> {
        let n = (RATE * secs) as usize;
        let mut v = Vec::with_capacity(n * 2);
        let mut seed = 0x1234_5678u32;
        for i in 0..n {
            let t = i as f32 / RATE;
            let env = if (t * 4.0).fract() < 0.4 { 0.9 } else { 0.08 };
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 9) as f32 / (1u32 << 23) as f32 - 1.0;
            let x = ((2.0 * PI * 110.0 * t).sin() * 0.5 + (2.0 * PI * 440.0 * t).sin() * 0.3 + (2.0 * PI * 3000.0 * t).sin() * 0.15 + noise * 0.05) * env;
            v.push(x);
            v.push(x * 0.7 + noise * 0.02);
        }
        v
    }

    /// Runs 1.5 s of busy sound. With `press`, every switch starts the other
    /// way and flips to `p` at 0.5 s, the way a person presses a button while
    /// sound plays (a repeat catches a slice, a looper closes its loop, a tape
    /// starts back up).
    fn run_with(kind: &str, p: &[f32], press: bool) -> Vec<f32> {
        let mut fx = make(kind, RATE, 2).unwrap();
        let k = catalogue::find(kind).unwrap();
        let mut v = busy(1.5);
        let at = if press { (RATE * 0.5) as usize * 2 } else { 0 };
        if press {
            let warm: Vec<f32> = k.params.iter().zip(p).map(|(q, x)| if q.kind == "switch" { 1.0 - x.round() } else { *x }).collect();
            fx.set(&warm);
            for c in v[..at].chunks_mut(512 * 2) {
                fx.process(c);
            }
        }
        fx.set(p);
        for c in v[at..].chunks_mut(512 * 2) {
            fx.process(c);
        }
        v
    }

    /// Knobs that need more than one press in a row to be heard. Undo takes
    /// back a second layer: `looper_records_plays_under_the_voice_and_undoes`
    /// covers it. Soften S sounds needs an S, which the test sound has none of:
    /// `voice_cleaner_softens_only_sharp_sounds` in etcher-fx covers it.
    const KNOB_NEEDS_MORE: &[&str] = &["looper.undo", "voice-cleaner.ess"];

    #[test]
    fn every_knob_changes_the_sound() {
        let mut deaf = Vec::new();
        // Spectrum, Tuner and the devices that move others leave the sound
        // alone; their own tests cover them.
        for k in KINDS.iter().filter(|k| make(k.id, 48_000.0, 2).is_some_and(|f| f.tap().is_none() && f.drive().is_none())) {
            let defaults = k.defaults();
            let mut on = defaults.clone();
            for (i, q) in k.params.iter().enumerate() {
                if q.kind == "switch" {
                    on[i] = 1.0;
                }
            }
            let mut wet = on.clone();
            if let Some(i) = k.params.iter().position(|q| q.id == "mix") {
                wet[i] = k.params[i].max;
            }
            for (i, q) in k.params.iter().enumerate() {
                let name = format!("{}.{}", k.id, q.id);
                if KNOB_NEEDS_MORE.contains(&name.as_str()) {
                    continue;
                }
                let ends: Vec<f32> = match q.kind {
                    "pick" => (0..q.choices.len()).map(|c| c as f32).collect(),
                    // A point near the bottom too: a range like "stop after
                    // 0 to 8000 ms" only shows inside the 1.5 s test sound.
                    _ => vec![q.min, q.def, q.max, q.min + (q.max - q.min) * 0.05],
                };
                // Defaults, every switch on, fully wet, then a handful of
                // random settings: a knob that only matters beside another
                // one (an EQ band's width needs some gain) gets its chance.
                let mut seed = 0x9e37_79b9u32 ^ (i as u32).wrapping_mul(2_654_435_761);
                let mut rnd = move || {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    (seed >> 8) as f32 / (1u32 << 24) as f32
                };
                let mut bases = vec![defaults.clone(), on.clone(), wet.clone()];
                // A gate that really opens and shuts on the test sound.
                if k.id == "gate" {
                    let mut g = defaults.clone();
                    for (id, x) in [("open", -10.0), ("hold", 0.0), ("floor", -40.0)] {
                        g[k.index(id).unwrap()] = x;
                    }
                    bases.push(g);
                }
                // A repeat that is held, catches every press and uses Slice length.
                if k.id == "repeat" {
                    let mut g = defaults.clone();
                    for (id, x) in [("repeat", 1.0), ("sync", 0.0), ("chance", 100.0), ("mix", 100.0), ("gate", 0.0)] {
                        g[k.index(id).unwrap()] = x;
                    }
                    bases.push(g);
                }
                // Settings that only matter on one path, object or mode.
                let paths: &[&[(&str, f32)]] = match k.id {
                    "roar" => &[
                        &[("route", 3.0), ("amount1", 60.0), ("amount2", 60.0), ("amount3", 60.0), ("shape2", 1.0), ("filter3", 1.0), ("res3", 60.0)],
                        &[("route", 5.0), ("feedback", 60.0), ("amount1", 60.0)],
                        &[("route", 6.0), ("feedback", 60.0), ("blend", 60.0)],
                    ],
                    "corpus" => &[&[("type", 4.0)]],
                    "shifter" => &[&[("mode", 2.0), ("freq", 300.0)]],
                    // Learns the noise before the 1.5 s test sound is over.
                    "voice-cleaner" => &[&[("learn_s", 0.5)]],
                    _ => &[],
                };
                for path in paths {
                    let mut g = defaults.clone();
                    for (id, x) in path.iter().chain(&[("mix", 100.0)]) {
                        g[k.index(id).unwrap()] = *x;
                    }
                    bases.push(g);
                }
                for _ in 0..8 {
                    bases.push(
                        k.params
                            .iter()
                            .map(|q| match q.kind {
                                "switch" => (rnd() < 0.5) as u8 as f32,
                                "pick" => ((rnd() * q.choices.len() as f32) as usize).min(q.choices.len() - 1) as f32,
                                _ => q.min + (q.max - q.min) * rnd(),
                            })
                            .collect(),
                    );
                }
                let heard = [false, true].iter().any(|&press| {
                    bases.iter().any(|base| {
                        let outs: Vec<Vec<f32>> = ends
                            .iter()
                            .map(|e| {
                                let mut p = base.clone();
                                p[i] = *e;
                                run_with(k.id, &p, press)
                            })
                            .collect();
                        outs.iter().skip(1).any(|o| o.iter().zip(&outs[0]).any(|(a, b)| (a - b).abs() > 1e-4))
                    })
                });
                if !heard {
                    deaf.push(name);
                }
            }
        }
        eprintln!("DEAF KNOBS ({}): {}", deaf.len(), deaf.join(", "));
        assert!(deaf.is_empty(), "{} knobs change nothing: {}", deaf.len(), deaf.join(", "));
    }
}
