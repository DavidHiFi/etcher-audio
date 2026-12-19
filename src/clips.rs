//! Clips, the way Ableton Live's Session view has them: every track has a
//! column of slots, a slot holds a sound, clicking it fires the sound into the
//! track (before the track's effects), and a track plays one clip at a time.
//! A whole row fires at once as a scene. Launch modes follow Live: Trigger,
//! Gate, Toggle and Repeat.
//!
//! The model (what is in each slot) lives in the session. What is playing
//! lives here, in the mixer thread, and the page and the MIDI buttons drive it
//! with presses and releases.
//!
//! Launches can wait for a musical grid (`Quantize`, off by default so the
//! old immediate behaviour is kept) driven by the shared tempo setting
//! (`fx::tempo_bpm`). When the session's clips change, a `Slots` push
//! reconciles the playing voice against the new table: same clip keeps
//! playing with its new gain/loop/follow settings, a moved clip follows its
//! slot, and a clip that is gone from the track stops.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn one() -> f32 {
    1.0
}
fn trigger() -> String {
    "trigger".into()
}
fn is_false(b: &bool) -> bool {
    !*b
}
fn is_one(v: &f32) -> bool {
    *v == 1.0
}
fn one_u8() -> u8 {
    1
}
fn hundred_u8() -> u8 {
    100
}
fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}
fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
fn is_one_u8(v: &u8) -> bool {
    *v == 1
}
fn is_hundred_u8(v: &u8) -> bool {
    *v == 100
}

/// Follow actions, as in Live: what a clip does when it finishes.
pub const FOLLOW_NONE: u8 = 0;
pub const FOLLOW_NEXT: u8 = 1;
pub const FOLLOW_PREV: u8 = 2;
pub const FOLLOW_STOP: u8 = 3;

/// Follow values from a file or the page, brought into range. An unknown
/// follow action means none, rather than something it was never meant to do.
fn clamp_follow(v: u8) -> u8 {
    if v <= FOLLOW_STOP { v } else { FOLLOW_NONE }
}
fn clamp_count(v: u8) -> u8 {
    v.clamp(1, 16)
}
fn clamp_chance(v: u8) -> u8 {
    v.min(100)
}
fn de_follow<'de, D>(d: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(clamp_follow(u8::deserialize(d)?))
}
fn de_count<'de, D>(d: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(clamp_count(u8::deserialize(d)?))
}
fn de_chance<'de, D>(d: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(clamp_chance(u8::deserialize(d)?))
}
fn is_trigger(s: &String) -> bool {
    s == "trigger"
}

/// The most slots a track may have.
pub const MAX_SLOTS: usize = 64;

pub const MODES: &[&str] = &["trigger", "gate", "toggle", "repeat"];

/// The furthest a clip can be pitched, in semitones either way.
pub const MAX_PITCH: f32 = 24.0;
/// The most points a clip's volume envelope may have.
pub const MAX_ENVELOPE: usize = 64;

/// One point of a clip's volume envelope: `t` seconds into the sound file
/// (so pitching the clip moves the envelope with the sound) and `v`, 0 to 2
/// times the clip's volume.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct EnvPoint {
    pub t: f32,
    pub v: f32,
}

/// How much faster a pitched clip plays. Pitch and speed move together, as
/// on tape (Live's Re-Pitch).
pub fn play_factor(pitch: f32) -> f64 {
    if pitch.is_finite() { 2f64.powf(pitch as f64 / 12.0).clamp(0.25, 4.0) } else { 1.0 }
}

/// The envelope's level `t` seconds into the sound: straight lines between
/// points, held before the first and after the last. Two points at the same
/// time make a step. No points means no change.
pub fn envelope_at(points: &[EnvPoint], t: f64) -> f32 {
    let Some(last) = points.last() else { return 1.0 };
    let i = points.partition_point(|p| p.t as f64 <= t);
    if i == 0 {
        return points[0].v;
    }
    if i == points.len() {
        return last.v;
    }
    let (a, b) = (points[i - 1], points[i]);
    let span = (b.t - a.t) as f64;
    if span <= 0.0 { b.v } else { a.v + (b.v - a.v) * ((t - a.t as f64) / span) as f32 }
}

/// One clip in a slot: a sound file and how it fires.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Clip {
    pub name: String,
    /// The sound file, a full path.
    pub file: String,
    /// trigger, gate, toggle or repeat.
    #[serde(default = "trigger", skip_serializing_if = "is_trigger")]
    pub mode: String,
    /// Plays round and round until stopped.
    #[serde(default, rename = "loop", skip_serializing_if = "is_false")]
    pub looped: bool,
    /// Clip volume, 0 to 2 (2 is +6 dB).
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub gain: f32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    /// What happens when the clip finishes: FOLLOW_NONE, NEXT, PREV or STOP.
    #[serde(default, deserialize_with = "de_follow", skip_serializing_if = "is_zero_u8")]
    pub follow: u8,
    /// Plays before the follow action fires, 1 to 16.
    #[serde(default = "one_u8", deserialize_with = "de_count", skip_serializing_if = "is_one_u8")]
    pub follow_count: u8,
    /// Chance the follow action fires, 0 to 100.
    #[serde(default = "hundred_u8", deserialize_with = "de_chance", skip_serializing_if = "is_hundred_u8")]
    pub follow_chance: u8,
    /// Semitones up or down, -24 to 24. Speed moves with it unless the clip
    /// is set to warp.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pitch: f32,
    /// Keeps the clip's length when pitched: the pitch shifts and the speed
    /// stays put, instead of moving together like tape.
    #[serde(default, skip_serializing_if = "is_false")]
    pub warp: bool,
    /// Volume over the clip's length. Empty means level.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub envelope: Vec<EnvPoint>,
}

impl Default for Clip {
    fn default() -> Clip {
        Clip {
            name: String::new(),
            file: String::new(),
            mode: trigger(),
            looped: false,
            gain: 1.0,
            color: String::new(),
            follow: FOLLOW_NONE,
            follow_count: 1,
            follow_chance: 100,
            pitch: 0.0,
            warp: false,
            envelope: Vec::new(),
        }
    }
}

/// A row of slots across every track.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Scene {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
}

impl Clip {
    pub fn check(&self) -> Result<(), String> {
        if self.file.trim().is_empty() {
            return Err(format!("clip \"{}\" needs a sound file", self.name));
        }
        if !MODES.contains(&self.mode.as_str()) {
            return Err(format!("clip \"{}\": \"{}\" isn't a launch mode (trigger, gate, toggle or repeat)", self.name, self.mode));
        }
        if !(0.0..=2.0).contains(&self.gain) {
            return Err(format!("clip \"{}\": volume must be 0-2", self.name));
        }
        if self.follow > FOLLOW_STOP {
            return Err(format!("clip \"{}\": follow must be none, next, previous or stop", self.name));
        }
        if !(1..=16).contains(&self.follow_count) {
            return Err(format!("clip \"{}\": follow plays must be 1-16", self.name));
        }
        if self.follow_chance > 100 {
            return Err(format!("clip \"{}\": follow chance must be 0-100", self.name));
        }
        if !(-MAX_PITCH..=MAX_PITCH).contains(&self.pitch) {
            return Err(format!("clip \"{}\": pitch must be -24 to 24 semitones", self.name));
        }
        if self.envelope.len() > MAX_ENVELOPE {
            return Err(format!("clip \"{}\": a volume envelope holds up to {MAX_ENVELOPE} points", self.name));
        }
        if self.envelope.iter().any(|p| !p.t.is_finite() || p.t < 0.0 || !(0.0..=2.0).contains(&p.v)) {
            return Err(format!("clip \"{}\": envelope points need a time from 0 up and a level of 0-2", self.name));
        }
        if self.envelope.windows(2).any(|w| w[1].t < w[0].t) {
            return Err(format!("clip \"{}\": envelope points must run in time order", self.name));
        }
        Ok(())
    }

    /// Bring the follow, pitch and envelope fields into range.
    pub fn tidy(&mut self) {
        self.follow = clamp_follow(self.follow);
        self.follow_count = clamp_count(self.follow_count);
        self.follow_chance = clamp_chance(self.follow_chance);
        self.pitch = if self.pitch.is_finite() { self.pitch.clamp(-MAX_PITCH, MAX_PITCH) } else { 0.0 };
        self.envelope.retain(|p| p.t.is_finite() && p.v.is_finite());
        for p in &mut self.envelope {
            p.t = p.t.max(0.0);
            p.v = p.v.clamp(0.0, 2.0);
        }
        self.envelope.sort_by(|a, b| a.t.total_cmp(&b.t));
        self.envelope.truncate(MAX_ENVELOPE);
    }
}

// ------------------------------------------------------------ sound files

/// A sound decoded to stereo at its own rate.
#[derive(Debug)]
pub struct Audio {
    pub rate: u32,
    /// Interleaved left, right.
    pub data: Vec<f32>,
}

impl Audio {
    pub fn frames(&self) -> usize {
        self.data.len() / 2
    }
    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / self.rate.max(1) as f64
    }
    /// The loudest sample in each of up to `n` equal stretches.
    pub fn peaks(&self, n: usize) -> Vec<f32> {
        let per = self.frames().div_ceil(n.max(1)).max(1) * 2;
        self.data.chunks(per).map(|c| c.iter().fold(0f32, |m, x| m.max(x.abs())).min(1.0)).collect()
    }
}

fn stereo(samples: &[f32], ch: usize) -> Vec<f32> {
    let ch = ch.max(1);
    let mut out = Vec::with_capacity(samples.len() / ch * 2);
    for fr in samples.chunks_exact(ch) {
        if ch == 1 {
            out.push(fr[0]);
            out.push(fr[0]);
        } else if ch == 2 {
            out.push(fr[0]);
            out.push(fr[1]);
        } else {
            // More than stereo (5.1 in WAV order: front L/R, centre, LFE,
            // surround L/R, ...): fold the extra channels in at -3 dB
            // instead of dropping them, surrounds to their own side.
            const SIDE: f32 = 0.7071;
            let mut l = fr[0];
            let mut r = fr[1];
            for (i, &x) in fr.iter().enumerate().skip(2) {
                match i {
                    4 | 6 => l += SIDE * x,
                    5 | 7 => r += SIDE * x,
                    _ => {
                        l += SIDE * x;
                        r += SIDE * x;
                    }
                }
            }
            out.push(l);
            out.push(r);
        }
    }
    out
}

/// Sound files a slot can hold. Keep in step with the page's picker accept
/// list in `ui/js/clips.js`.
pub const EXTS: &[&str] = &["wav", "mp3", "flac", "ogg", "oga", "m4a", "aac", "aif", "aiff"];

/// The longest sound warp will stretch, in seconds. A warp is worked out
/// during clip preparation. Past this a warped clip plays as
/// without warp (speed follows pitch).
pub const MAX_WARP_SECS: f64 = 60.0;
/// Bound the scratch buffers at high source rates too. A minute of 48 kHz
/// audio fits, and higher-rate material reaches the frame limit sooner.
const MAX_WARP_FRAMES: usize = 60 * 48_000;

/// The frequency ratio for a pitch in semitones: 12 up is double. Clamped
/// to the same 0.25-4 as the tape speed.
pub fn pitch_ratio(pitch: f32) -> f32 {
    play_factor(pitch) as f32
}

/// The grain a warp works in at this rate: about 40 ms, a power of two so
/// the 50% overlap windows add up to one.
fn warp_frame(rate: u32) -> usize {
    ((rate.max(1) as usize * 40 / 1000).clamp(128, 4096)).next_power_of_two().min(4096)
}

/// The mono sample at frame `i`, for matching grains up.
fn mono(d: &[f32], i: usize) -> f64 {
    (d.get(2 * i).copied().unwrap_or(0.0) + d.get(2 * i + 1).copied().unwrap_or(0.0)) as f64 * 0.5
}

/// The start near `nominal` whose grain best continues the last one: the
/// offset whose mono shape matches `target` most closely (normalised
/// cross-correlation). Every few frames first, then each frame around the
/// best, so a long sound stretches in a fraction of the time.
fn best_continuation(d: &[f32], frames: usize, nominal: usize, target: usize, tol: usize, cl: usize) -> usize {
    if frames < 8 {
        return nominal.min(frames.saturating_sub(1));
    }
    let cl = cl.min(frames / 2).max(1);
    let target = target.min(frames - cl);
    let lo = nominal.saturating_sub(tol);
    let hi = (nominal + tol).min(frames - cl);
    if hi <= lo {
        return lo.min(frames - 1);
    }
    let corr = |p: usize| -> f64 {
        let (mut s, mut e) = (0.0f64, 0.0f64);
        for i in 0..cl {
            let a = mono(d, p + i);
            let b = mono(d, target + i);
            s += a * b;
            e += a * a;
        }
        s / (e.sqrt() + 1e-9)
    };
    let stride = 4.min(hi - lo);
    let (mut best, mut bestv) = (lo, f64::NEG_INFINITY);
    let mut p = lo;
    while p <= hi {
        let v = corr(p);
        if v > bestv {
            bestv = v;
            best = p;
        }
        p += stride;
    }
    for p in best.saturating_sub(stride).max(lo)..=(best + stride).min(hi) {
        let v = corr(p);
        if v > bestv {
            bestv = v;
            best = p;
        }
    }
    best
}

/// Stretch `frames` stereo frames by `ratio` (longer above 1) without moving
/// the pitch: Hann grains are overlap-added, each placed where it best
/// continues the one before. The result is `round(frames * ratio)` frames.
fn stretch(d: &[f32], frames: usize, frame: usize, ratio: f64) -> Vec<f32> {
    let hs = frame / 2;
    let ha = ((hs as f64 / ratio).round() as usize).max(1);
    let out_frames = ((frames as f64 * ratio).round() as usize).max(1);
    let count = out_frames.div_ceil(hs) + 2;
    let total = count * hs + frame;
    let mut out = vec![0f32; total * 2];
    let mut norm = vec![0f32; total];
    let win: Vec<f32> = (0..frame).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / frame as f32).cos()).collect();
    let tol = (hs / 4).min(512);
    let cl = hs.min(256).max(1);
    let mut prev = 0usize;
    for k in 0..count {
        let nominal = (k as f64 * ha as f64).round() as usize;
        let pos = if k == 0 || tol == 0 { nominal.min(frames.saturating_sub(1)) } else { best_continuation(d, frames, nominal, prev + hs, tol, cl) };
        let at = k * hs;
        let n = frame.min(frames.saturating_sub(pos)).min(total.saturating_sub(at));
        for i in 0..n {
            let w = win[i];
            out[2 * (at + i)] += d[2 * (pos + i)] * w;
            out[2 * (at + i) + 1] += d[2 * (pos + i) + 1] * w;
            norm[at + i] += w;
        }
        prev = pos;
    }
    // Divide by the window sum: under the first and last half-grain the sum
    // is short, and this gives the sound back at full level there instead of
    // fading it in and out.
    for i in 0..total {
        if norm[i] > 1e-3 {
            let g = 1.0 / norm[i];
            out[2 * i] *= g;
            out[2 * i + 1] *= g;
        } else {
            out[2 * i] = 0.0;
            out[2 * i + 1] = 0.0;
        }
    }
    out.truncate(out_frames * 2);
    out
}

/// Read `out_frames` stereo frames from `src` at `step` frames each, with
/// straight lines between neighbours: the pitch moves by `step` and the
/// length becomes `out_frames`.
fn resample(src: &[f32], src_frames: usize, out_frames: usize, step: f64) -> Vec<f32> {
    let mut out = Vec::with_capacity(out_frames * 2);
    if src_frames == 0 || out_frames == 0 {
        return out;
    }
    let step = if step.is_finite() && step > 0.0 { step } else { 1.0 };
    let last = src_frames - 1;
    for f in 0..out_frames {
        let p = (f as f64 * step).min(last as f64);
        let i = p as usize;
        let t = (p - i as f64) as f32;
        let j = (i + 1).min(last);
        out.push(src[2 * i] + (src[2 * j] - src[2 * i]) * t);
        out.push(src[2 * i + 1] + (src[2 * j + 1] - src[2 * i + 1]) * t);
    }
    out
}

/// `a` pitch-shifted by `pitch` semitones with its length and rate kept
/// (warp), or None when there is nothing to do: no pitch, no sound, or a
/// sound too short or too long to stretch. The stretch happens here, once,
/// when the pitch changes, never in the per-sample mix.
pub fn warp_audio(a: &Audio, pitch: f32) -> Option<Audio> {
    let ratio = pitch_ratio(pitch) as f64;
    if !ratio.is_finite() || (ratio - 1.0).abs() < 1e-4 {
        return None;
    }
    let frames = a.frames();
    if !(16..=MAX_WARP_FRAMES).contains(&frames) || a.rate == 0 || a.seconds() > MAX_WARP_SECS {
        return None;
    }
    let mut frame = warp_frame(a.rate);
    while frame * 2 > frames && frame > 8 {
        frame /= 2;
    }
    if frame < 8 {
        return None;
    }
    let st = stretch(&a.data, frames, frame, ratio);
    let st_frames = st.len() / 2;
    if st_frames < 2 {
        return None;
    }
    // Read the stretched sound at its own length over the clip's: the
    // pitch moves by about `ratio` and the length comes back exactly.
    Some(Audio { rate: a.rate, data: resample(&st, st_frames, frames, st_frames as f64 / frames as f64) })
}

/// The longest sound a slot may hold, on every decode path.
const MAX_SECS: f64 = 60.0 * 30.0;

/// Decode a whole sound file: WAV here, everything else through symphonia.
pub fn decode_file(p: &Path) -> Result<Audio, String> {
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let too_long = |a: &Audio| a.seconds() > MAX_SECS;
    if ext == "wav" {
        // The header alone says how long it is, so an over-long WAV is
        // refused before the whole file is read into memory.
        if let Ok(info) = crate::wav::info_file(p) {
            if info.rate > 0 && info.frames as f64 > MAX_SECS * info.rate as f64 {
                return Err(format!("{name} is longer than half an hour; clips are for short sounds"));
            }
        }
        let b = std::fs::read(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
        if let Ok((info, s)) = crate::wav::decode(&b) {
            let a = Audio { rate: info.rate, data: stereo(&s, info.channels as usize) };
            if too_long(&a) {
                return Err(format!("{name} is longer than half an hour; clips are for short sounds"));
            }
            return Ok(a);
        }
    }
    decode_any(p)
}

fn decode_any(p: &Path) -> Result<Audio, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::errors::Error;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let f = std::fs::File::open(p).map_err(|e| format!("cannot open {}: {e}", p.display()))?;
    let mss = MediaSourceStream::new(Box::new(f), Default::default());
    let mut hint = Hint::new();
    if let Some(e) = p.extension().and_then(|e| e.to_str()) {
        hint.with_extension(e);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|_| format!("{name} isn't a sound file Etcher can play"))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
        .ok_or_else(|| format!("{name} has no sound in it"))?;
    let id = track.id;
    let mut rate = track.codec_params.sample_rate.unwrap_or(0);
    let mut dec = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|_| format!("{name} uses a kind of sound Etcher can't play"))?;
    let mut out: Vec<f32> = Vec::new();
    let mut buf: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => break,
            Err(_) => break,
        };
        if packet.track_id() != id {
            continue;
        }
        match dec.decode(&packet) {
            Ok(d) => {
                let spec = *d.spec();
                rate = spec.rate;
                let ch = spec.channels.count();
                let b = buf.get_or_insert_with(|| SampleBuffer::new(d.capacity() as u64, spec));
                if b.capacity() < d.capacity() * ch {
                    *b = SampleBuffer::new(d.capacity() as u64, spec);
                }
                b.copy_interleaved_ref(d);
                out.extend(stereo(b.samples(), ch));
            }
            Err(Error::DecodeError(_)) => continue,
            Err(_) => break,
        }
        if out.len() > 48_000 * 2 * 60 * 30 {
            return Err(format!("{name} is longer than half an hour; clips are for short sounds"));
        }
    }
    if out.is_empty() || rate == 0 {
        return Err(format!("{name} has no sound in it"));
    }
    Ok(Audio { rate, data: out })
}

/// Decoded sounds, kept so a press never waits on the disk twice. Held to a
/// byte budget (oldest evicted first) rather than cleared wholesale, and
/// keyed on (modified time, length) so a same-timestamp replacement with a
/// different length is re-decoded instead of serving the old audio.
type Stamp = Option<(std::time::SystemTime, u64)>;

struct CacheInner {
    map: HashMap<PathBuf, (Stamp, Arc<Audio>)>,
    /// Least recently used first.
    order: std::collections::VecDeque<PathBuf>,
    bytes: usize,
}

const CACHE_MAX_BYTES: usize = 512 * 1024 * 1024;
const CACHE_MAX_ENTRIES: usize = 4096;

fn audio_bytes(a: &Audio) -> usize {
    a.data.len() * std::mem::size_of::<f32>()
}

fn trim_cache(inner: &mut CacheInner, max_bytes: usize, max_entries: usize) {
    while (inner.bytes > max_bytes || inner.map.len() > max_entries) && inner.order.len() > 1 {
        let Some(old) = inner.order.pop_front() else { break };
        if let Some((_, a)) = inner.map.remove(&old) {
            inner.bytes = inner.bytes.saturating_sub(audio_bytes(&a));
        }
    }
}

struct WarpEntry {
    source: std::sync::Weak<Audio>,
    pitch: u32,
    audio: Option<Arc<Audio>>,
}

pub struct Cache {
    inner: Mutex<CacheInner>,
    // Separate from decoded audio so normal cache reads can proceed while
    // one request renders a warp. The mixer never touches this mutex.
    warps: Mutex<std::collections::VecDeque<WarpEntry>>,
}

impl Default for Cache {
    fn default() -> Cache {
        Cache { inner: Mutex::new(CacheInner { map: HashMap::new(), order: std::collections::VecDeque::new(), bytes: 0 }), warps: Mutex::new(Default::default()) }
    }
}

impl Cache {
    pub fn warped(&self, source: &Arc<Audio>, pitch: f32) -> Option<Arc<Audio>> {
        if play_factor(pitch) == 1.0 {
            return None;
        }
        let pitch_bits = pitch.to_bits();
        let source_key = Arc::downgrade(source);
        let mut entries = self.warps.lock().unwrap();
        entries.retain(|entry| entry.source.strong_count() > 0);
        if let Some(at) = entries.iter().position(|entry| entry.pitch == pitch_bits && entry.source.ptr_eq(&source_key)) {
            let entry = entries.remove(at).unwrap();
            let audio = entry.audio.clone();
            entries.push_back(entry);
            return audio;
        }

        let audio = warp_audio(source, pitch).map(Arc::new);
        entries.push_back(WarpEntry { source: source_key, pitch: pitch_bits, audio: audio.clone() });
        let mut bytes: usize = entries.iter().filter_map(|entry| entry.audio.as_deref()).map(audio_bytes).sum();
        while entries.len() > 1 && (entries.len() > 64 || bytes > 128 * 1024 * 1024) {
            if let Some(entry) = entries.pop_front() {
                bytes -= entry.audio.as_deref().map_or(0, audio_bytes);
            }
        }
        audio
    }

    pub fn get(&self, file: &str) -> Result<Arc<Audio>, String> {
        let p = PathBuf::from(file.trim());
        let stamp: Stamp = std::fs::metadata(&p).ok().and_then(|m| m.modified().ok().map(|t| (t, m.len())));
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some((s, a)) = inner.map.get(&p) {
                if *s == stamp {
                    let a = Arc::clone(a);
                    if let Some(at) = inner.order.iter().position(|x| x == &p) {
                        let x = inner.order.remove(at).unwrap();
                        inner.order.push_back(x);
                    }
                    return Ok(a);
                }
            }
        }
        if !p.is_file() {
            return Err(format!("the sound file {} isn't there any more", p.display()));
        }
        let a = Arc::new(decode_file(&p)?);
        let mut inner = self.inner.lock().unwrap();
        if let Some((_, old)) = inner.map.remove(&p) {
            inner.bytes = inner.bytes.saturating_sub(audio_bytes(&old));
        }
        if let Some(at) = inner.order.iter().position(|x| x == &p) {
            inner.order.remove(at);
        }
        inner.bytes += audio_bytes(&a);
        inner.map.insert(p.clone(), (stamp, Arc::clone(&a)));
        inner.order.push_back(p);
        trim_cache(&mut inner, CACHE_MAX_BYTES, CACHE_MAX_ENTRIES);
        Ok(a)
    }
}

/// Where sounds added from the page are kept.
pub fn dir() -> PathBuf {
    crate::settings::dir().join("Clips")
}

// ------------------------------------------------------------ playback

/// How long a launch waits for the tempo grid, in beats: `Beats(4.0)` is
/// one bar of 4/4. `None` is the old behaviour — a press lands in the next
/// mixer block. The grid length in frames comes from `fx::tempo_bpm()`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Quantize {
    None,
    Beats(f32),
}

impl Quantize {
    pub fn beats(self) -> f32 {
        match self {
            Quantize::None => 0.0,
            Quantize::Beats(b) => b,
        }
    }

    fn sanitized(self) -> Quantize {
        let b = self.beats();
        if b.is_finite() && b > 0.0 {
            Quantize::Beats(b.clamp(0.25, 64.0))
        } else {
            Quantize::None
        }
    }

    /// A setting word: "none", "bar"/"global", "beat"/"1/4", "1/8", "1/16",
    /// "1/2", "2bars", "4bars". Anything else means `None`.
    pub fn parse(s: &str) -> Quantize {
        match s.trim().to_ascii_lowercase().as_str() {
            "1/16" | "sixteenth" => Quantize::Beats(0.25),
            "1/8" | "eighth" => Quantize::Beats(0.5),
            "beat" | "1beat" | "1/4" | "quarter" => Quantize::Beats(1.0),
            "1/2" | "half" | "2beats" => Quantize::Beats(2.0),
            "bar" | "1bar" | "global" => Quantize::Beats(4.0),
            "2bar" | "2bars" => Quantize::Beats(8.0),
            "4bar" | "4bars" => Quantize::Beats(16.0),
            _ => Quantize::None,
        }
    }
}

/// What the page or a button asks the player to do.
pub enum Cmd {
    /// A slot was pressed (mouse down, key down, note on).
    Press { track: String, slot: usize, mode: String, looped: bool, gain: f32, audio: Arc<Audio> },
    /// The slot was let go (matters for Gate and Repeat).
    Release { track: String, slot: usize },
    /// A track's stop button.
    Stop { track: String },
    /// Stop every clip.
    StopAll,
    /// A row fired: each track plays its clip in that row, or stops.
    Scene { plays: Vec<(String, usize, bool, f32, Arc<Audio>)>, stops: Vec<String> },
    /// Scene rows moved: a row was put in at `at` (`gone` false), or the row
    /// at `at` was taken out (`gone` true). Playing clips keep playing and
    /// their slot numbers follow their rows; a clip in a removed row stops.
    Rows { at: usize, gone: bool },
    /// The clips on a track, by slot, decoded sounds included, so a finished
    /// clip can launch the one below or above it and a launched clip carries
    /// its own follow settings. Sent before a press or a scene fires, and
    /// again when the track's clips change. A push also reconciles the
    /// playing voice: it follows its sound to a new slot if the clip moved,
    /// takes the pushed settings live if the clip was edited, and fades out
    /// if its sound is in no slot any more (undo, set open, move).
    Slots { track: String, clips: Vec<Option<LaunchSpec>> },
    /// A clip was edited in its menu while it may be playing: apply the new
    /// gain, loop, mode and follow settings to the voice in that slot at
    /// once, instead of waiting for a relaunch. A new sound file is not
    /// carried here; it arrives with `Slots` (which retunes a voice still
    /// on the old sound, or stops it) or on the next launch.
    Update { track: String, slot: usize, looped: bool, gain: f32, mode: String, follow: u8, follow_count: u8, follow_chance: u8 },
    /// A different set was opened or made: every voice fades out, all slot
    /// tables and pending launches are forgotten, and the tempo clock
    /// starts again at frame zero. The quantize setting itself is kept.
    Reset,
    /// Set how long launches wait for the tempo grid (`Quantize::None`
    /// keeps the old immediate launches). Launches already waiting fire
    /// at the next block.
    SetQuantize(Quantize),
    /// The Arrangement timeline and its transport.
    Arr(crate::arrange::ArrCmd),
}

/// One clip as the player needs it to launch it, by press or by follow action.
#[derive(Clone)]
pub struct LaunchSpec {
    pub mode: String,
    pub looped: bool,
    pub gain: f32,
    pub audio: Arc<Audio>,
    pub follow: u8,
    pub follow_count: u8,
    pub follow_chance: u8,
    /// Semitones, as `Clip::pitch`.
    pub pitch: f32,
    /// A prepared pitch-shifted copy with the same frame count and rate.
    pub warped: Option<Arc<Audio>>,
    /// Shared, so handing it to the mixer thread never copies the points.
    pub envelope: Arc<[EnvPoint]>,
}

/// What `Player::mix` does with a voice whose follow count ran out
/// mid-block.
enum Settle {
    /// Start this voice at the frame the old play ended, in the same block.
    Launch(Voice),
    /// The roll was lost: a looping voice carries on from its wrap point.
    Resume,
    /// Stop sounding here (a finished play, or a follow Stop).
    Drop,
}

/// What a track is playing, for the page.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Playing {
    pub slot: usize,
    /// Seconds into the clip.
    pub pos: f64,
    /// The clip's length in seconds.
    pub len: f64,
}

/// Fades that keep starts and stops from clicking.
const FADE_MS: f64 = 4.0;

/// How often Repeat fires while held: an eighth note at the set tempo
/// (Live retriggers Repeat on the launch grid), so 0.25 s at 120 BPM,
/// a third of a second at 90 BPM. A tempo outside 30-300 (or none) is
/// taken as 120.
fn clamp_bpm(bpm: f64) -> f64 {
    if bpm.is_finite() && bpm > 0.0 { bpm.clamp(30.0, 300.0) } else { 120.0 }
}

fn repeat_interval_secs(bpm: f64) -> f64 {
    30.0 / clamp_bpm(bpm)
}

fn repeat_frames(rate: u32) -> f64 {
    repeat_interval_secs(crate::fx::tempo_bpm() as f64) * rate.max(1) as f64
}

/// What a clip that finished its plays should do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowAction {
    /// Nothing: a looping clip keeps looping, another stays stopped.
    Nothing,
    /// Launch the clip in this slot on the same track.
    Launch(usize),
    /// Stop the track.
    Stop,
}

/// Decide a follow action once a play has finished. `roll` is 0 to 99, so a
/// chance of 100 always fires and 0 never does. Next or previous with no
/// clip at the target slot stops the track, as in Live.
pub fn follow_action(follow: u8, slot: usize, plays_done: u32, follow_count: u8, chance: u8, roll: u8, has_target: bool) -> FollowAction {
    if follow == FOLLOW_NONE || plays_done < clamp_count(follow_count) as u32 {
        return FollowAction::Nothing;
    }
    if roll >= clamp_chance(chance) {
        return FollowAction::Nothing;
    }
    match follow {
        FOLLOW_NEXT => {
            if has_target { FollowAction::Launch(slot + 1) } else { FollowAction::Stop }
        }
        FOLLOW_PREV => {
            if has_target && slot > 0 { FollowAction::Launch(slot - 1) } else { FollowAction::Stop }
        }
        FOLLOW_STOP => FollowAction::Stop,
        _ => FollowAction::Nothing,
    }
}

struct Voice {
    slot: usize,
    audio: Arc<Audio>,
    pos: f64,
    looped: bool,
    gain: f32,
    /// 0 to 1: fading in, or out when `ending`.
    env: f32,
    ending: bool,
    /// Repeat mode: frames until it fires again from the top.
    repeat_in: Option<f64>,
    /// Gate and Repeat: letting go of the slot stops it.
    held: bool,
    /// The follow settings of the clip that launched this voice.
    follow: u8,
    follow_count: u8,
    follow_chance: u8,
    /// Speed from the clip's pitch: 1 as recorded, and always 1 when
    /// warped, because the warped sound already carries the pitch.
    factor: f64,
    warped: Option<Arc<Audio>>,
    envelope: Arc<[EnvPoint]>,
    /// Plays finished since this voice started (loop wraps, or ends).
    plays_done: u32,
    /// Frame in the current `mix` call at which a play finished having
    /// reached the follow count. `mix` stops there; the player settles the
    /// follow action and starts whatever comes next in the same block, at
    /// that frame, instead of a block late.
    follow_at: Option<usize>,
}

impl Voice {
    fn new(slot: usize, audio: Arc<Audio>, looped: bool, gain: f32, repeat: bool, rate: u32) -> Voice {
        Voice { slot, audio, pos: 0.0, looped, gain, env: 0.0, ending: false, repeat_in: repeat.then(|| repeat_frames(rate)), held: false, follow: FOLLOW_NONE, follow_count: 1, follow_chance: 100, factor: 1.0, warped: None, envelope: Arc::from([]), plays_done: 0, follow_at: None }
    }

    /// Take the follow, pitch and envelope settings of the clip this voice
    /// is playing.
    fn settings_from(&mut self, spec: &LaunchSpec) {
        self.follow = clamp_follow(spec.follow);
        self.follow_count = clamp_count(spec.follow_count);
        self.follow_chance = clamp_chance(spec.follow_chance);
        self.warped = spec.warped.as_ref().filter(|_| Arc::ptr_eq(&self.audio, &spec.audio)).cloned();
        self.factor = if self.warped.is_some() { 1.0 } else { play_factor(spec.pitch) };
        self.envelope = spec.envelope.clone();
    }

    /// Apply edited clip settings to a voice that is already sounding, so a
    /// volume, loop, mode or follow change is heard at once rather than on
    /// the next launch. `held` is only cleared (a clip turned back to
    /// Trigger or Toggle must not stop when the slot is let go); a launch
    /// by press sets it, a scene or follow launch leaves it clear.
    fn retune(&mut self, looped: bool, gain: f32, mode: &str, follow: u8, follow_count: u8, follow_chance: u8, rate: u32) {
        self.looped = looped;
        self.gain = if gain.is_finite() { gain.clamp(0.0, 2.0) } else { 1.0 };
        self.follow = clamp_follow(follow);
        self.follow_count = clamp_count(follow_count);
        self.follow_chance = clamp_chance(follow_chance);
        if mode == "repeat" {
            if self.repeat_in.is_none() {
                self.repeat_in = Some(repeat_frames(rate));
            }
        } else {
            self.repeat_in = None;
            if mode == "trigger" || mode == "toggle" {
                self.held = false;
            }
        }
    }

    fn retune_from(&mut self, spec: &LaunchSpec, rate: u32) {
        self.retune(spec.looped, spec.gain, &spec.mode, spec.follow, spec.follow_count, spec.follow_chance, rate);
        self.settings_from(spec);
    }

    /// Add this voice into `out` (stereo). False once it has finished.
    /// When a play finishes having reached the follow count, mixing stops
    /// at that frame with `follow_at` set; the player settles the follow
    /// there and mixes what follows into the rest of the block.
    fn mix(&mut self, out: &mut [f32], rate: u32) -> bool {
        let frames = out.len() / 2;
        // Warped, the sound read is the pitch-shifted copy; it has the same
        // frames and rate as the original, so position, loops and the
        // envelope in seconds all keep their meaning.
        let play = self.warped.as_deref().unwrap_or(&self.audio);
        let n = play.frames();
        if n == 0 {
            return false;
        }
        let step = play.rate as f64 / rate.max(1) as f64 * self.factor;
        let secs = 1.0 / play.rate.max(1) as f64;
        let de = (1000.0 / (FADE_MS * rate.max(1) as f64)) as f32;
        let d = &play.data;
        for f in 0..frames {
            if let Some(r) = self.repeat_in.as_mut() {
                *r -= 1.0;
                if *r <= 0.0 {
                    *r += repeat_frames(rate);
                    self.pos = 0.0;
                }
            }
            if self.pos >= n as f64 {
                if self.looped {
                    // A remainder, not a subtraction: pitched up, one step can
                    // pass the end of a very short clip more than once.
                    self.pos %= n as f64;
                    self.plays_done += 1;
                    if self.follow != FOLLOW_NONE && !self.ending && self.plays_done >= clamp_count(self.follow_count) as u32 {
                        self.follow_at = Some(f);
                        return true;
                    }
                } else if self.repeat_in.is_some() {
                    // Repeat holds silence until it fires again. The fade
                    // envelope still advances, so stopping a short Repeat
                    // clip ends its tail instead of freezing it until the
                    // next retrigger.
                    if self.ending {
                        self.env -= de;
                        if self.env <= 0.0 {
                            return false;
                        }
                    } else if self.env < 1.0 {
                        self.env = (self.env + de).min(1.0);
                    }
                    continue;
                } else {
                    self.plays_done += 1;
                    if self.follow != FOLLOW_NONE && !self.ending && self.plays_done < clamp_count(self.follow_count) as u32 {
                        // Still short of the follow count: play it again.
                        self.pos = 0.0;
                    } else {
                        if self.follow != FOLLOW_NONE && !self.ending {
                            self.follow_at = Some(f);
                        }
                        return self.follow_at.is_some();
                    }
                }
            }
            if self.ending {
                self.env -= de;
                if self.env <= 0.0 {
                    return false;
                }
            } else if self.env < 1.0 {
                self.env = (self.env + de).min(1.0);
            }
            let i = self.pos as usize;
            let t = (self.pos - i as f64) as f32;
            let j = if i + 1 < n { i + 1 } else if self.looped { 0 } else { i };
            let level = if self.envelope.is_empty() { 1.0 } else { envelope_at(&self.envelope, self.pos * secs) };
            let g = self.gain * self.env * level;
            out[2 * f] += (d[2 * i] + (d[2 * j] - d[2 * i]) * t) * g;
            out[2 * f + 1] += (d[2 * i + 1] + (d[2 * j + 1] - d[2 * i + 1]) * t) * g;
            self.pos += step;
        }
        true
    }
}

impl LaunchSpec {
    /// A fresh voice playing this clip, with its own follow settings. The
    /// clip's mode rides along: a Repeat clip retriggers on its interval
    /// (it is not held, so stopping the track or launching another clip
    /// ends it), and a Gate clip launched this way simply plays through.
    fn voice(&self, slot: usize, rate: u32) -> Voice {
        self.voice_held(slot, false, rate)
    }

    fn voice_held(&self, slot: usize, held: bool, rate: u32) -> Voice {
        let mut v = Voice::new(slot, Arc::clone(&self.audio), self.looped, self.gain, self.mode == "repeat", rate);
        v.held = held;
        v.settings_from(self);
        v
    }
}

/// A launch waiting for its grid point (one per track; a new press, scene
/// or stop for the track replaces it). Follow launches are not queued:
/// they fire at the exact frame the finished clip ends.
enum PendingKind {
    Launch { slot: usize, spec: LaunchSpec, held: bool },
    Stop,
}

struct Pending {
    kind: PendingKind,
    /// Engine-rate frame of the grid point it fires at.
    due: f64,
}

/// Every track's playing clip, plus clips fading out after a stop.
pub struct Player {
    on: HashMap<String, Voice>,
    tails: Vec<(String, Voice)>,
    /// Each track's clips by slot, for follow actions.
    slots: HashMap<String, Vec<Option<LaunchSpec>>>,
    /// Xorshift state for follow chance rolls, as the Beat Repeat rolls.
    rng: u32,
    /// Launches waiting for the tempo grid, by track.
    pending: HashMap<String, Pending>,
    /// How long launches wait for the grid. Off (`None`) by default, so
    /// presses land as they always have until a setting turns this on.
    quantize: Quantize,
    /// Engine-rate frames mixed since the player started (or the last
    /// `Reset`): the shared tempo/bar clock launches quantize to. It
    /// advances once per mixer block, when the first track mixed in a
    /// block turns up again (see `mix`).
    clock_frames: f64,
    /// Frames in the last block mixed, and the tracks already mixed in
    /// the block now sounding. `mix` is called once per sounding track
    /// per block, so a track turning up twice marks a new block.
    block_frames: usize,
    clock_seen: Vec<String>,
    /// The Arrangement timeline, which session clips override per track.
    pub arr: crate::arrange::ArrPlayer,
}

impl Default for Player {
    fn default() -> Player {
        Player { on: HashMap::new(), tails: Vec::new(), slots: HashMap::new(), rng: 0x9E37_79B9, pending: HashMap::new(), quantize: Quantize::None, clock_frames: 0.0, block_frames: 0, clock_seen: Vec::new(), arr: Default::default() }
    }
}

impl Player {
    fn start(&mut self, track: &str, v: Voice) {
        // A session clip takes the track over from the Arrangement, as in Live.
        self.arr.apply(crate::arrange::ArrCmd::Override(track.to_string()));
        self.stop(track);
        self.on.insert(track.to_string(), v);
    }

    fn stop(&mut self, track: &str) {
        if let Some(mut v) = self.on.remove(track) {
            v.ending = true;
            self.tails.push((track.to_string(), v));
        }
    }

    /// The clip the player last heard a track holds in a slot.
    fn spec(&self, track: &str, slot: usize) -> Option<&LaunchSpec> {
        self.slots.get(track).and_then(|t| t.get(slot)).and_then(|o| o.as_ref())
    }

    /// A pushed slot table just changed under a playing voice (a clip was
    /// edited, moved, undone or the set changed). Keep the voice sounding
    /// on the same decoded sound: retuned from its spec where it now
    /// sits, moved to that slot if the clip moved, and faded out if the
    /// sound is in no slot any more. Spec and voice share the cache's
    /// `Arc`, so pointer equality is clip identity here.
    fn reconcile(&mut self, track: &str, rate: u32) {
        let Some(mut v) = self.on.remove(track) else { return };
        let slots = self.slots.get(track).cloned().unwrap_or_default();
        let at = |i: usize, v: &Voice| slots.get(i).and_then(|o| o.as_ref()).filter(|s| Arc::ptr_eq(&s.audio, &v.audio)).map(|_| i);
        let found = at(v.slot, &v).or_else(|| (0..slots.len()).find_map(|i| at(i, &v)));
        match found {
            Some(i) => {
                v.slot = i;
                if let Some(s) = slots.get(i).and_then(|o| o.as_ref()) {
                    v.retune_from(s, rate);
                }
                self.on.insert(track.to_string(), v);
            }
            None => {
                v.ending = true;
                self.tails.push((track.to_string(), v));
            }
        }
    }

    /// Settle a follow action at the frame a play finished: launch the
    /// target clip in the same block, keep a looping clip looping when
    /// the chance roll is lost (`Resume`), or drop the voice there.
    fn settle_follow(&mut self, track: &str, slot: usize, follow: u8, count: u8, chance: u8, plays: u32, looped: bool, rate: u32) -> Settle {
        let target = match follow {
            FOLLOW_NEXT => Some(slot + 1),
            FOLLOW_PREV => slot.checked_sub(1),
            _ => None,
        };
        let spec = target.and_then(|ts| self.spec(track, ts).cloned());
        let roll = self.roll100();
        match follow_action(follow, slot, plays, count, chance, roll, spec.is_some()) {
            FollowAction::Launch(ts) => match spec {
                Some(s) => Settle::Launch(s.voice(ts, rate)),
                None => Settle::Drop,
            },
            FollowAction::Stop => Settle::Drop,
            FollowAction::Nothing => {
                if looped {
                    Settle::Resume
                } else {
                    Settle::Drop
                }
            }
        }
    }

    /// A roll from 0 to 99, for follow chances.
    fn roll100(&mut self) -> u8 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        ((x >> 8) % 100) as u8
    }

    pub fn apply(&mut self, cmd: Cmd, rate: u32) {
        match cmd {
            Cmd::Press { track, slot, mode, looped, gain, audio } => {
                let playing_here = self.on.get(&track).map(|v| v.slot == slot && !v.ending).unwrap_or(false);
                match mode.as_str() {
                    "toggle" if playing_here => self.stop(&track),
                    m => {
                        let mut v = Voice::new(slot, audio, looped, gain, m == "repeat", rate);
                        v.held = m == "gate" || m == "repeat";
                        let spec = self.spec(&track, slot).cloned();
                        if let Some(s) = &spec {
                            v.settings_from(s);
                        }
                        self.start(&track, v);
                    }
                }
            }
            Cmd::Release { track, slot } => {
                // Only Gate and Repeat stop when the slot is let go.
                let held = self.on.get(&track).map(|v| v.slot == slot && v.held).unwrap_or(false);
                if held {
                    self.stop(&track);
                }
            }
            Cmd::Stop { track } => self.stop(&track),
            Cmd::StopAll => {
                let ids: Vec<String> = self.on.keys().cloned().collect();
                for id in ids {
                    self.stop(&id);
                }
            }
            Cmd::Scene { plays, stops } => {
                for (track, slot, looped, gain, audio) in plays {
                    // The slot table carries the clip's mode: a Repeat clip
                    // in the row retriggers on its interval, a Gate clip
                    // plays through (nothing is held on a scene launch).
                    let spec = self.spec(&track, slot).cloned();
                    let repeat = spec.as_ref().map(|s| s.mode == "repeat").unwrap_or(false);
                    let mut v = Voice::new(slot, audio, looped, gain, repeat, rate);
                    if let Some(s) = &spec {
                        v.settings_from(s);
                    }
                    self.start(&track, v);
                }
                for t in stops {
                    self.stop(&t);
                }
            }
            Cmd::Update { track, slot, looped, gain, mode, follow, follow_count, follow_chance } => {
                // Only the voice in that very slot takes the edit; a voice
                // playing something else on the track is left alone.
                if let Some(v) = self.on.get_mut(&track) {
                    if v.slot == slot && !v.ending {
                        v.retune(looped, gain, &mode, follow, follow_count, follow_chance, rate);
                    }
                }
            }
            Cmd::Rows { at, gone } => {
                let hit: Vec<String> = self.on.iter().filter(|(_, v)| gone && v.slot == at).map(|(k, _)| k.clone()).collect();
                for t in hit {
                    self.stop(&t);
                }
                let shift = |v: &mut Voice| {
                    if gone && v.slot > at {
                        v.slot -= 1;
                    } else if !gone && v.slot >= at {
                        v.slot += 1;
                    }
                };
                self.on.values_mut().for_each(shift);
                self.tails.iter_mut().for_each(|(_, v)| shift(v));
                for t in self.slots.values_mut() {
                    if gone {
                        if at < t.len() {
                            t.remove(at);
                        }
                    } else if at <= t.len() {
                        t.insert(at, None);
                    }
                }
            }
            Cmd::Reset => {
                // Every voice fades out, slot tables and pending launches
                // are forgotten, and the tempo clock starts again at frame
                // zero. The quantize setting itself is kept.
                let ids: Vec<String> = self.on.keys().cloned().collect();
                for id in ids {
                    self.stop(&id);
                }
                self.slots.clear();
                self.pending.clear();
                self.clock_frames = 0.0;
                self.block_frames = 0;
                self.clock_seen.clear();
            }
            Cmd::SetQuantize(q) => {
                // Waiting launches come due at once, so they fire at the
                // next block whichever way the setting went.
                self.quantize = q.sanitized();
                for p in self.pending.values_mut() {
                    p.due = self.clock_frames;
                }
            }
            Cmd::Slots { track, clips } => {
                self.slots.insert(track.clone(), clips);
                self.reconcile(&track, rate);
            }
            Cmd::Arr(c) => self.arr.apply(c),
        }
    }

    /// Is anything sounding on this track (playing or fading out)?
    pub fn active(&self, track: &str) -> bool {
        self.on.contains_key(track) || self.tails.iter().any(|(t, _)| t == track)
    }

    /// Add the track's clip sound into `out`.
    pub fn mix(&mut self, track: &str, out: &mut [f32], rate: u32) {
        // A follow settles at the exact frame its play finished, inside
        // this block: the launched clip sounds from that frame rather
        // than a block late, and a looping clip does not overshoot into
        // its next loop while the block finishes. A lost chance roll
        // resumes the looping voice at its wrap point, in the same block.
        let total = out.len() / 2;
        let mut offset = 0usize;
        while offset < total {
            let mut sounding = true;
            let mut pending: Option<(usize, usize, u8, u8, u8, u32, bool)> = None;
            if let Some(v) = self.on.get_mut(track) {
                sounding = v.mix(&mut out[2 * offset..], rate);
                if let Some(f) = v.follow_at.take() {
                    pending = Some((f, v.slot, v.follow, v.follow_count, v.follow_chance, v.plays_done, v.looped));
                }
            } else {
                sounding = false;
            }
            match pending {
                Some((f, slot, follow, count, chance, plays, looped)) => {
                    offset += f;
                    match self.settle_follow(track, slot, follow, count, chance, plays, looped, rate) {
                        // The old voice ended at this frame; the new one
                        // replaces it here, fade-in and all, no tail.
                        Settle::Launch(v) => {
                            self.on.insert(track.to_string(), v);
                        }
                        Settle::Resume => {}
                        Settle::Drop => {
                            self.on.remove(track);
                            break;
                        }
                    }
                }
                None => {
                    if !sounding {
                        self.on.remove(track);
                    }
                    break;
                }
            }
        }
        if !self.tails.is_empty() {
            let mut i = 0;
            while i < self.tails.len() {
                if self.tails[i].0 == track && !self.tails[i].1.mix(out, rate) {
                    self.tails.swap_remove(i);
                } else {
                    i += 1;
                }
            }
        }
    }

    /// Forget tracks that are gone.
    pub fn prune(&mut self, keep: &dyn Fn(&str) -> bool) {
        self.arr.prune(keep);
        self.on.retain(|k, _| keep(k));
        self.tails.retain(|(k, _)| keep(k));
        self.slots.retain(|k, _| keep(k));
    }

    pub fn playing(&self, track: &str, rate: u32) -> Option<Playing> {
        let v = self.on.get(track)?;
        let _ = rate;
        let len = v.audio.seconds();
        let pos = v.pos / v.audio.rate.max(1) as f64;
        Some(Playing { slot: v.slot, pos: if v.looped && len > 0.0 { pos % len } else { pos.min(len) }, len })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize, rate: u32) -> Arc<Audio> {
        let mut data = Vec::new();
        for i in 0..frames {
            let x = (i as f32 * 0.05).sin() * 0.5;
            data.push(x);
            data.push(x);
        }
        Arc::new(Audio { rate, data })
    }

    /// A flat tone, so a block can be read frame by frame to tell whose
    /// sound is in it (the launch fade reaches full level in 192 frames).
    fn flat(frames: usize, v: f32) -> Arc<Audio> {
        Arc::new(Audio { rate: 48_000, data: vec![v; frames * 2] })
    }

    fn block(p: &mut Player, frames: usize) -> Vec<f32> {
        let mut out = vec![0f32; frames * 2];
        p.mix("sb", &mut out, 48_000);
        out
    }

    fn press(p: &mut Player, mode: &str, slot: usize, a: &Arc<Audio>) {
        p.apply(Cmd::Press { track: "sb".into(), slot, mode: mode.into(), looped: false, gain: 1.0, audio: Arc::clone(a) }, 48_000);
    }

    fn run(p: &mut Player, frames: usize) -> f32 {
        let mut out = vec![0f32; frames * 2];
        p.mix("sb", &mut out, 48_000);
        out.iter().fold(0f32, |m, x| m.max(x.abs()))
    }

    #[test]
    fn trigger_plays_to_the_end_then_stops() {
        let a = tone(4800, 48_000);
        let mut p = Player::default();
        press(&mut p, "trigger", 0, &a);
        assert!(run(&mut p, 2400) > 0.1);
        p.apply(Cmd::Release { track: "sb".into(), slot: 0 }, 48_000);
        assert!(p.playing("sb", 48_000).is_some(), "letting go doesn't stop a Trigger clip");
        assert!(run(&mut p, 2400) > 0.1);
        run(&mut p, 100);
        assert!(!p.active("sb"), "a one-shot ends by itself");
    }

    #[test]
    fn toggle_second_press_stops() {
        let a = tone(48_000, 48_000);
        let mut p = Player::default();
        press(&mut p, "toggle", 1, &a);
        run(&mut p, 480);
        assert_eq!(p.playing("sb", 48_000).map(|x| x.slot), Some(1));
        press(&mut p, "toggle", 1, &a);
        assert!(p.playing("sb", 48_000).is_none());
        run(&mut p, 480);
        assert!(!p.active("sb"), "the fade-out finishes within a block");
    }

    #[test]
    fn one_clip_per_track() {
        let a = tone(48_000, 48_000);
        let mut p = Player::default();
        press(&mut p, "trigger", 0, &a);
        press(&mut p, "trigger", 2, &a);
        assert_eq!(p.playing("sb", 48_000).map(|x| x.slot), Some(2));
    }

    #[test]
    fn gate_stops_on_release_and_loop_wraps() {
        let a = tone(480, 48_000);
        let mut p = Player::default();
        p.apply(Cmd::Press { track: "sb".into(), slot: 0, mode: "gate".into(), looped: true, gain: 1.0, audio: Arc::clone(&a) }, 48_000);
        assert!(run(&mut p, 4800) > 0.1, "a looped clip keeps going past its end");
        p.apply(Cmd::Release { track: "sb".into(), slot: 0 }, 48_000);
        run(&mut p, 480);
        assert!(!p.active("sb"));
    }

    #[test]
    fn repeat_fires_again_while_held() {
        let a = tone(480, 48_000);
        let mut p = Player::default();
        press(&mut p, "repeat", 0, &a);
        run(&mut p, 6000);
        assert!(p.active("sb"));
        // The quarter-second mark restarts it from the top.
        assert!(run(&mut p, 6000 + 480) > 0.1);
    }

    #[test]
    fn plays_other_rates_at_the_right_speed() {
        let a = tone(44_100, 44_100);
        let mut p = Player::default();
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 24_000);
        let at = p.playing("sb", 48_000).unwrap();
        assert!((at.pos - 0.5).abs() < 0.01, "half a second in, got {}", at.pos);
        assert!((at.len - 1.0).abs() < 1e-6);
    }

    #[test]
    fn decodes_wav_files() {
        let d = std::env::temp_dir().join(format!("etcher-clip-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("beep.wav");
        let mono: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.1).sin() * 0.25).collect();
        std::fs::write(&f, crate::wav::encode(&mono, 48_000, 1, crate::wav::Format::Pcm16)).unwrap();
        let a = decode_file(&f).unwrap();
        assert_eq!((a.rate, a.frames()), (48_000, 4800));
        let c = Cache::default();
        assert!(Arc::ptr_eq(&c.get(f.to_str().unwrap()).unwrap(), &c.get(f.to_str().unwrap()).unwrap()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn checks_clips() {
        let mut c = Clip { name: "Airhorn".into(), file: "C:\\a.wav".into(), ..Default::default() };
        assert!(c.check().is_ok());
        c.mode = "hold".into();
        assert!(c.check().is_err());
        let j: Clip = serde_json::from_str(r#"{"name":"x","file":"y","loop":true}"#).unwrap();
        assert!(j.looped && j.mode == "trigger" && j.gain == 1.0);
        assert_eq!((j.follow, j.follow_count, j.follow_chance), (FOLLOW_NONE, 1, 100), "an old set has no follow actions");
    }

    fn spec(audio: &Arc<Audio>, looped: bool, follow: u8, count: u8, chance: u8) -> LaunchSpec {
        LaunchSpec { mode: "trigger".into(), looped, gain: 1.0, audio: Arc::clone(audio), follow, follow_count: count, follow_chance: chance, pitch: 0.0, warped: None, envelope: Arc::from([]) }
    }

    fn set_slots(p: &mut Player, clips: Vec<Option<LaunchSpec>>) {
        p.apply(Cmd::Slots { track: "sb".into(), clips }, 48_000);
    }

    fn press_loop(p: &mut Player, slot: usize, a: &Arc<Audio>) {
        p.apply(Cmd::Press { track: "sb".into(), slot, mode: "trigger".into(), looped: true, gain: 1.0, audio: Arc::clone(a) }, 48_000);
    }

    fn at(p: &Player) -> Option<usize> {
        p.playing("sb", 48_000).map(|x| x.slot)
    }

    #[test]
    fn follow_action_decides() {
        use FollowAction::*;
        assert_eq!(follow_action(FOLLOW_NONE, 0, 9, 1, 100, 0, true), Nothing);
        assert_eq!(follow_action(FOLLOW_NEXT, 0, 1, 2, 100, 0, true), Nothing, "not enough plays yet");
        assert_eq!(follow_action(FOLLOW_NEXT, 2, 1, 1, 100, 99, true), Launch(3));
        assert_eq!(follow_action(FOLLOW_PREV, 2, 1, 1, 100, 0, true), Launch(1));
        assert_eq!(follow_action(FOLLOW_NEXT, 2, 1, 1, 100, 0, false), Stop, "no clip below stops the track");
        assert_eq!(follow_action(FOLLOW_PREV, 0, 1, 1, 100, 0, false), Stop, "no clip above stops the track");
        assert_eq!(follow_action(FOLLOW_STOP, 2, 3, 2, 100, 50, true), Stop);
        assert_eq!(follow_action(FOLLOW_NEXT, 0, 1, 1, 0, 0, true), Nothing, "chance 0 never fires");
        assert_eq!(follow_action(FOLLOW_NEXT, 0, 1, 1, 50, 49, true), Launch(1));
        assert_eq!(follow_action(FOLLOW_NEXT, 0, 1, 1, 50, 50, true), Nothing);
        assert_eq!(follow_action(9, 0, 1, 1, 100, 0, true), Nothing, "an unknown follow does nothing");
    }

    #[test]
    fn follow_fields_default_clamp_and_round_trip() {
        let j: Clip = serde_json::from_str(r#"{"name":"x","file":"y"}"#).unwrap();
        assert!(!serde_json::to_string(&j).unwrap().contains("follow"), "defaults are not stored");
        let j: Clip = serde_json::from_str(r#"{"name":"x","file":"y","follow":3,"follow_count":99,"follow_chance":250}"#).unwrap();
        assert_eq!((j.follow, j.follow_count, j.follow_chance), (FOLLOW_STOP, 16, 100), "loaded values clamp into range");
        let j: Clip = serde_json::from_str(r#"{"name":"x","file":"y","follow":9,"follow_count":0}"#).unwrap();
        assert_eq!((j.follow, j.follow_count), (FOLLOW_NONE, 1));
        let mut c: Clip = serde_json::from_str(r#"{"name":"x","file":"y","follow":1,"follow_count":2,"follow_chance":50}"#).unwrap();
        assert_eq!(serde_json::from_str::<Clip>(&serde_json::to_string(&c).unwrap()).unwrap(), c);
        c.follow_count = 0;
        assert!(c.check().is_err(), "an out-of-range count in code still fails the check");
        c.tidy();
        assert_eq!(c.follow_count, 1);
        assert!(c.check().is_ok());
    }

    #[test]
    fn follow_next_launches_clip_below_at_natural_finish() {
        let a = tone(480, 48_000);
        let b = tone(48_000, 48_000);
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, false, FOLLOW_NEXT, 1, 100)), Some(spec(&b, false, FOLLOW_NONE, 1, 100))]);
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 480);
        assert_eq!(at(&p), Some(0));
        run(&mut p, 480);
        assert_eq!(at(&p), Some(1), "the clip below starts when this one ends");
        assert!(run(&mut p, 480) > 0.1, "and it sounds");
    }

    #[test]
    fn follow_previous_launches_clip_above() {
        let a = tone(480, 48_000);
        let b = tone(48_000, 48_000);
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&b, false, FOLLOW_NONE, 1, 100)), Some(spec(&a, false, FOLLOW_PREV, 1, 100))]);
        press(&mut p, "trigger", 1, &a);
        run(&mut p, 480);
        run(&mut p, 480);
        assert_eq!(at(&p), Some(0));
    }

    #[test]
    fn follow_count_two_fires_after_second_play_only() {
        let a = tone(480, 48_000);
        let b = tone(48_000, 48_000);
        // Not looping: the clip plays itself again to reach the count.
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, false, FOLLOW_NEXT, 2, 100)), Some(spec(&b, false, FOLLOW_NONE, 1, 100))]);
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 480);
        run(&mut p, 480);
        assert_eq!(at(&p), Some(0), "one play is not enough, and the second just ended");
        run(&mut p, 480);
        assert_eq!(at(&p), Some(1), "after the second play the next clip starts");
        // Looping: the second wrap is the trigger, the first is not.
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, true, FOLLOW_NEXT, 2, 100)), Some(spec(&b, false, FOLLOW_NONE, 1, 100))]);
        press_loop(&mut p, 0, &a);
        run(&mut p, 480);
        run(&mut p, 480);
        assert_eq!(at(&p), Some(0), "the first wrap keeps looping");
        run(&mut p, 480);
        assert_eq!(at(&p), Some(1), "the second wrap launches the next clip");
    }

    #[test]
    fn follow_stop_ends_a_looping_track() {
        let a = tone(480, 48_000);
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, true, FOLLOW_STOP, 2, 100))]);
        press_loop(&mut p, 0, &a);
        run(&mut p, 480);
        run(&mut p, 480);
        assert_eq!(at(&p), Some(0), "still looping after one play");
        run(&mut p, 480);
        assert_eq!(at(&p), None, "the second play stops the track");
        run(&mut p, 480);
        assert!(!p.active("sb"), "the fade-out finishes too");
    }

    #[test]
    fn follow_chance_zero_never_fires() {
        let a = tone(480, 48_000);
        let b = tone(48_000, 48_000);
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, true, FOLLOW_NEXT, 1, 0)), Some(spec(&b, false, FOLLOW_NONE, 1, 100))]);
        press_loop(&mut p, 0, &a);
        for _ in 0..10 {
            run(&mut p, 480);
        }
        assert_eq!(at(&p), Some(0), "a looping clip keeps looping when the chance is 0");
    }

    #[test]
    fn follow_with_no_clip_at_the_target_stops_the_track() {
        let a = tone(480, 48_000);
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, false, FOLLOW_NEXT, 1, 100))]);
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 480);
        run(&mut p, 480);
        assert_eq!(at(&p), None);
        assert!(!p.active("sb"));
    }

    #[test]
    fn follow_chain_launched_clips_follow_their_own_settings() {
        let a = tone(480, 48_000);
        let b = tone(48_000, 48_000);
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, false, FOLLOW_NEXT, 1, 100)), Some(spec(&a, false, FOLLOW_NEXT, 1, 100)), Some(spec(&b, false, FOLLOW_NONE, 1, 100))]);
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 480);
        run(&mut p, 480);
        assert_eq!(at(&p), Some(1), "the first hop lands on the middle clip");
        run(&mut p, 480);
        run(&mut p, 480);
        assert_eq!(at(&p), Some(2), "the launched clip follows on to the third");
    }

    #[test]
    fn user_stop_and_launch_do_not_trigger_follow() {
        let a = tone(480, 48_000);
        let b = tone(48_000, 48_000);
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, false, FOLLOW_NEXT, 1, 100)), Some(spec(&b, false, FOLLOW_NONE, 1, 100))]);
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 240);
        p.apply(Cmd::Stop { track: "sb".into() }, 48_000);
        run(&mut p, 960);
        assert!(!p.active("sb"), "stopping the track by hand never launches the next clip");
        // Launching another clip by hand replaces this one, follow or not.
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, false, FOLLOW_NEXT, 1, 100)), Some(spec(&b, false, FOLLOW_NONE, 1, 100))]);
        press(&mut p, "trigger", 0, &a);
        press(&mut p, "trigger", 1, &b);
        run(&mut p, 960);
        assert_eq!(at(&p), Some(1));
    }

    #[test]
    fn stereo_downmixes_channels_past_the_second() {
        assert_eq!(stereo(&[0.5], 1), vec![0.5, 0.5], "mono is centred");
        assert_eq!(stereo(&[1.0, 2.0], 2), vec![1.0, 2.0]);
        // Four channels: centre and the fourth are folded into both sides.
        let d = stereo(&[1.0, 1.0, 1.0, 1.0], 4);
        assert!((d[0] - (1.0 + 2.0 * 0.7071)).abs() < 1e-6 && (d[1] - (1.0 + 2.0 * 0.7071)).abs() < 1e-6, "got {d:?}");
        // 5.1: the fifth channel (surround left) reaches the left side only.
        let d = stereo(&[0.0, 0.0, 0.0, 0.0, 1.0, 0.5], 6);
        assert!((d[0] - 0.7071).abs() < 1e-6 && (d[1] - 0.5 * 0.7071).abs() < 1e-6, "got {d:?}");
    }

    #[test]
    fn repeat_interval_follows_the_tempo() {
        assert!((repeat_interval_secs(120.0) - 0.25).abs() < 1e-9, "an eighth at 120 BPM");
        assert!((repeat_interval_secs(60.0) - 0.5).abs() < 1e-9);
        assert!((repeat_interval_secs(180.0) - 30.0 / 180.0).abs() < 1e-9);
        assert!((repeat_interval_secs(0.0) - 0.25).abs() < 1e-9, "no tempo read means 120");
        assert!((repeat_interval_secs(9999.0) - 0.1).abs() < 1e-9, "clamped to 300 BPM");
    }

    #[test]
    fn wav_longer_than_half_an_hour_is_refused_from_its_header() {
        let d = std::env::temp_dir().join(format!("etcher-clip-long-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("long.wav");
        let short: Vec<f32> = vec![0.0; 10];
        std::fs::write(&f, crate::wav::encode(&short, 1_000, 1, crate::wav::Format::Pcm16)).unwrap();
        // Stretch the file past half an hour at 1 kHz mono; the header
        // check refuses it without decoding the lot.
        std::fs::File::options().write(true).open(&f).unwrap().set_len(44 + 1801 * 1000 * 2 + 100).unwrap();
        let e = decode_file(&f).unwrap_err();
        assert!(e.contains("longer than half an hour"), "got {e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cache_rekeys_on_length_even_at_the_same_mtime() {
        let d = std::env::temp_dir().join(format!("etcher-clip-cache-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("beep.wav");
        let path = f.to_str().unwrap();
        let mono: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.1).sin() * 0.25).collect();
        std::fs::write(&f, crate::wav::encode(&mono, 48_000, 1, crate::wav::Format::Pcm16)).unwrap();
        let c = Cache::default();
        let first = c.get(path).unwrap();
        assert_eq!(first.frames(), 4800);
        let stamp = std::fs::metadata(&f).unwrap().modified().unwrap();
        // A replacement with the same timestamp but a new length must not
        // keep serving the old audio.
        let mono: Vec<f32> = mono[..2400].to_vec();
        std::fs::write(&f, crate::wav::encode(&mono, 48_000, 1, crate::wav::Format::Pcm16)).unwrap();
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(stamp).unwrap();
        let second = c.get(path).unwrap();
        assert_eq!(second.frames(), 2400);
        assert!(!Arc::ptr_eq(&first, &second));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cache_trim_evicts_oldest_over_budget_not_everything() {
        let c = Cache::default();
        {
            let mut inner = c.inner.lock().unwrap();
            for name in ["a.wav", "b.wav", "c.wav"] {
                let a = Arc::new(Audio { rate: 48_000, data: vec![0.0; 100] });
                inner.bytes += audio_bytes(&a);
                inner.map.insert(PathBuf::from(name), (None, a));
                inner.order.push_back(PathBuf::from(name));
            }
            trim_cache(&mut inner, 500, CACHE_MAX_ENTRIES);
            assert_eq!(inner.map.len(), 1, "only the newest fits in 500 bytes of samples");
            assert!(inner.map.contains_key(Path::new("c.wav")));
            assert_eq!(inner.bytes, 400);
        }
    }

    #[test]
    fn follow_starts_the_next_clip_at_the_frame_this_one_ends() {
        let a = flat(480, 0.9);
        let b = flat(48_000, -0.9);
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, false, FOLLOW_NEXT, 1, 100)), Some(spec(&b, false, FOLLOW_NONE, 1, 100))]);
        press(&mut p, "trigger", 0, &a);
        // One block spanning the end: the second half is the next clip,
        // already 480 frames in, not silence and not a block-late start.
        let out = block(&mut p, 960);
        assert!(out[2 * 700] < -0.1, "frame 700 should be the launched clip, got {}", out[2 * 700]);
        let pl = p.playing("sb", 48_000).unwrap();
        assert_eq!(pl.slot, 1);
        assert!((pl.pos - 0.01).abs() < 0.001, "480 frames into the launched clip, got {}", pl.pos);
    }

    #[test]
    fn looping_follow_does_not_overshoot_and_a_lost_roll_resumes() {
        let a = flat(480, 0.9);
        let b = flat(48_000, -0.9);
        // Chance 100: the wrap hands over mid-block, no second loop of
        // the old clip leaking past its end.
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, true, FOLLOW_NEXT, 1, 100)), Some(spec(&b, false, FOLLOW_NONE, 1, 100))]);
        press_loop(&mut p, 0, &a);
        let out = block(&mut p, 960);
        assert!(out[2 * 700] < -0.1, "frame 700 should be the launched clip, got {}", out[2 * 700]);
        assert_eq!(at(&p), Some(1));
        // Chance 0: the same wrap resumes this clip from its top, mid-block.
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, true, FOLLOW_NEXT, 1, 0)), Some(spec(&b, false, FOLLOW_NONE, 1, 100))]);
        press_loop(&mut p, 0, &a);
        let out = block(&mut p, 960);
        assert!(out[2 * 700] > 0.1, "frame 700 should be this clip again, got {}", out[2 * 700]);
        assert_eq!(at(&p), Some(0));
    }

    #[test]
    fn stopping_a_short_repeat_clip_ends_its_tail_in_the_gap() {
        let a = tone(480, 48_000);
        let mut p = Player::default();
        press(&mut p, "repeat", 0, &a);
        run(&mut p, 480);
        assert!(p.active("sb"), "the clip ended before its interval, held in the gap");
        p.apply(Cmd::Release { track: "sb".into(), slot: 0 }, 48_000);
        run(&mut p, 480);
        assert!(!p.active("sb"), "the fade-out runs in the gap instead of freezing to the next retrigger");
    }

    #[test]
    fn scene_and_follow_launches_honour_a_repeat_spec() {
        let a = tone(480, 48_000);
        let mut rep = spec(&a, false, FOLLOW_NONE, 1, 100);
        rep.mode = "repeat".into();
        // Scene launch of a Repeat clip: it holds its silence and fires
        // again instead of ending for good.
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(rep.clone())]);
        p.apply(Cmd::Scene { plays: vec![("sb".into(), 0, false, 1.0, Arc::clone(&a))], stops: vec![] }, 48_000);
        run(&mut p, 480);
        run(&mut p, 480);
        assert_eq!(at(&p), Some(0), "a scene-launched Repeat clip is still on after its first play");
        // Follow launch into a Repeat clip behaves the same.
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, false, FOLLOW_NEXT, 1, 100)), Some(rep)]);
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 480);
        run(&mut p, 480);
        run(&mut p, 480);
        assert_eq!(at(&p), Some(1), "the followed-into Repeat clip holds after its play");
    }

    #[test]
    fn update_retunes_the_playing_voice() {
        let a = tone(480, 48_000);
        let mut p = Player::default();
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 240);
        p.apply(Cmd::Update { track: "sb".into(), slot: 0, looped: true, gain: 0.25, mode: "repeat".into(), follow: FOLLOW_NEXT, follow_count: 2, follow_chance: 50 }, 48_000);
        {
            let v = p.on.get("sb").unwrap();
            assert!(v.looped && (v.gain - 0.25).abs() < 1e-6, "loop and volume apply at once");
            assert!(v.repeat_in.is_some(), "repeat mode arms from now");
            assert_eq!((v.follow, v.follow_count, v.follow_chance), (FOLLOW_NEXT, 2, 50));
        }
        // An edit naming another slot leaves this voice alone.
        p.apply(Cmd::Update { track: "sb".into(), slot: 9, looped: false, gain: 2.0, mode: "trigger".into(), follow: FOLLOW_NONE, follow_count: 1, follow_chance: 100 }, 48_000);
        assert!((p.on.get("sb").unwrap().gain - 0.25).abs() < 1e-6);
        // Back to Trigger disarms repeat, and the clip loops past its end
        // because the loop edit was live too.
        p.apply(Cmd::Update { track: "sb".into(), slot: 0, looped: true, gain: 1.0, mode: "trigger".into(), follow: FOLLOW_NONE, follow_count: 1, follow_chance: 100 }, 48_000);
        assert!(p.on.get("sb").unwrap().repeat_in.is_none());
        assert!(run(&mut p, 960) > 0.1);
        assert_eq!(at(&p), Some(0));
    }

    #[test]
    fn slots_push_remaps_a_moved_clip_and_stops_a_gone_one() {
        let a = tone(480, 48_000);
        let b = tone(48_000, 48_000);
        // The clip moved to slot 2: the voice follows it there.
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, false, FOLLOW_NONE, 1, 100))]);
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 240);
        set_slots(&mut p, vec![None, None, Some(spec(&a, false, FOLLOW_NONE, 1, 100))]);
        assert_eq!(at(&p), Some(2), "the playing highlight follows the moved clip");
        run(&mut p, 240);
        assert_eq!(at(&p), Some(2), "and it keeps sounding to its end");
        // A slots push that retunes the same sound applies live.
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, false, FOLLOW_NONE, 1, 100))]);
        press(&mut p, "trigger", 0, &a);
        let mut quieter = spec(&a, true, FOLLOW_NONE, 1, 100);
        quieter.gain = 0.5;
        set_slots(&mut p, vec![Some(quieter)]);
        {
            let v = p.on.get("sb").unwrap();
            assert!(v.looped && (v.gain - 0.5).abs() < 1e-6, "the pushed settings land on the voice");
        }
        run(&mut p, 960);
        assert_eq!(at(&p), Some(0), "looping now, so it plays past its end");
        // The sound is in no slot any more (undoing its add, say): fade out.
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(spec(&a, false, FOLLOW_NONE, 1, 100))]);
        press(&mut p, "trigger", 0, &a);
        set_slots(&mut p, vec![Some(spec(&b, false, FOLLOW_NONE, 1, 100))]);
        assert_eq!(at(&p), None, "the stale voice leaves the slot");
        assert!(p.active("sb"), "fading out, not cut dead");
        run(&mut p, 480);
        assert!(!p.active("sb"));
    }

    fn points(p: &[(f32, f32)]) -> Vec<EnvPoint> {
        p.iter().map(|&(t, v)| EnvPoint { t, v }).collect()
    }

    /// `spec` with a pitch and an envelope.
    fn shaped(audio: &Arc<Audio>, looped: bool, pitch: f32, env: &[(f32, f32)]) -> LaunchSpec {
        LaunchSpec { pitch, envelope: points(env).into(), ..spec(audio, looped, FOLLOW_NONE, 1, 100) }
    }

    #[test]
    fn pitch_sets_the_speed() {
        assert_eq!(play_factor(0.0), 1.0);
        assert!((play_factor(12.0) - 2.0).abs() < 1e-9);
        assert!((play_factor(-12.0) - 0.5).abs() < 1e-9);
        assert_eq!((play_factor(99.0), play_factor(-99.0), play_factor(f32::NAN)), (4.0, 0.25, 1.0));
    }

    #[test]
    fn an_octave_up_ends_in_half_the_time() {
        let a = flat(4800, 0.5);
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(shaped(&a, false, 12.0, &[]))]);
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 2300);
        assert!(p.active("sb"));
        run(&mut p, 200);
        assert!(!p.active("sb"));
    }

    #[test]
    fn a_pitch_change_reaches_a_playing_clip() {
        let a = flat(48_000, 0.5);
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(shaped(&a, false, 0.0, &[]))]);
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 4800);
        set_slots(&mut p, vec![Some(shaped(&a, false, 12.0, &[]))]);
        run(&mut p, 4800);
        let pos = p.playing("sb", 48_000).unwrap().pos;
        assert!((pos - 0.3).abs() < 0.005, "0.1 s as recorded, then 0.1 s at double speed, got {pos}");
    }

    /// How strongly one frequency is in a window of a sound: its magnitude
    /// there (a Goertzel pass), so a pitch shift can be told exactly.
    fn at_freq(d: &[f32], at: usize, len: usize, rate: u32, freq: f32) -> f64 {
        let w = std::f64::consts::TAU * freq as f64 / rate as f64;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for i in 0..len {
            let x = (d[2 * (at + i)] + d[2 * (at + i) + 1]) as f64 * 0.5;
            let s0 = x + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - coeff * s1 * s2).sqrt()
    }

    #[test]
    fn warp_shifts_pitch_and_keeps_length() {
        let rate = 48_000u32;
        let frames = 24_000usize;
        let data: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let x = (std::f32::consts::TAU * 440.0 * i as f32 / rate as f32).sin() * 0.5;
                [x, x]
            })
            .collect();
        let a = Audio { rate, data };
        let at = frames / 4;
        let len = 2048;
        let (g440, g880) = (at_freq(&a.data, at, len, rate, 440.0), at_freq(&a.data, at, len, rate, 880.0));
        assert!(g440 > 10.0 * g880, "the tone is 440 Hz: {g440} vs {g880}");
        let up = warp_audio(&a, 12.0).unwrap();
        assert_eq!((up.frames(), up.rate), (frames, rate), "warp keeps the length and rate");
        let (u440, u880) = (at_freq(&up.data, at, len, rate, 440.0), at_freq(&up.data, at, len, rate, 880.0));
        assert!(u880 > 10.0 * u440, "an octave up moves it to 880 Hz: {u440} vs {u880}");
        assert!(up.data.iter().fold(0f32, |m, x| m.max(x.abs())) > 0.2, "and keeps the level");
        let dn = warp_audio(&a, -12.0).unwrap();
        let (d220, d440) = (at_freq(&dn.data, at, len, rate, 220.0), at_freq(&dn.data, at, len, rate, 440.0));
        assert!(d220 > 10.0 * d440, "an octave down moves it to 220 Hz: {d440} vs {d220}");
        assert!(warp_audio(&a, 0.0).is_none(), "no pitch, nothing to do");
        assert!(warp_audio(&a, f32::NAN).is_none());
        assert!(warp_audio(&Audio { rate, data: vec![] }, 12.0).is_none());
        assert!(warp_audio(&Audio { rate, data: vec![0.1; 8] }, 12.0).is_none(), "tiny sounds are left alone");
    }

    #[test]
    fn warp_keeps_the_length_while_tape_moves_it() {
        // 0.1 s of sound.
        let a = tone(4800, 48_000);
        // Tape: +12 plays twice as fast, so 960 frames cover 0.04 s.
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(shaped(&a, false, 12.0, &[]))]);
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 960);
        let tape = p.playing("sb", 48_000).unwrap().pos;
        assert!((tape - 0.04).abs() < 0.001, "tape moves speed with pitch, got {tape}");
        let warped = LaunchSpec { warped: warp_audio(&a, 12.0).map(Arc::new), ..shaped(&a, false, 12.0, &[]) };
        // Warp: the same pitch shift with the length kept, so 960 frames
        // cover 0.02 s, and the voice reads a pitch-shifted copy.
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(shaped(&a, false, 12.0, &[]))]);
        press(&mut p, "trigger", 0, &a);
        set_slots(&mut p, vec![Some(warped.clone())]);
        run(&mut p, 960);
        let w = p.playing("sb", 48_000).unwrap().pos;
        assert!((w - 0.02).abs() < 0.001, "warp keeps the length, got {w}");
        assert!(p.on.get("sb").unwrap().warped.is_some(), "and plays the shifted copy");
        // Off again: back to tape speed, from where it is.
        set_slots(&mut p, vec![Some(shaped(&a, false, 12.0, &[]))]);
        run(&mut p, 480);
        let back = p.playing("sb", 48_000).unwrap().pos;
        assert!((back - 0.04).abs() < 0.001, "tape again, got {back}");
        // The switch is remembered for the slot's next launch.
        p.apply(Cmd::Stop { track: "sb".into() }, 48_000);
        run(&mut p, 480);
        set_slots(&mut p, vec![Some(warped.clone())]);
        press(&mut p, "trigger", 0, &a);
        run(&mut p, 480);
        let again = p.playing("sb", 48_000).unwrap().pos;
        assert!((again - 0.01).abs() < 0.001, "a later launch still warps, got {again}");
    }

    #[test]
    fn warp_cache_reuses_audio_only_for_the_same_source_and_pitch() {
        let cache = Cache::default();
        let source = tone(1024, 48_000);
        let warped = cache.warped(&source, 12.0).unwrap();
        assert!(Arc::ptr_eq(&warped, &cache.warped(&source, 12.0).unwrap()));
        assert!(!Arc::ptr_eq(&warped, &cache.warped(&source, -12.0).unwrap()));
        let replacement = tone(1024, 48_000);
        assert!(!Arc::ptr_eq(&warped, &cache.warped(&replacement, 12.0).unwrap()));
    }

    #[test]
    fn warp_defaults_off_and_round_trips() {
        let j: Clip = serde_json::from_str(r#"{"name":"x","file":"y"}"#).unwrap();
        assert!(!j.warp, "an old set has no warp");
        assert!(!serde_json::to_string(&j).unwrap().contains("warp"), "the default is not stored");
        let c = Clip { warp: true, ..j };
        let back: Clip = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert!(back.warp);
    }

    #[test]
    fn a_tiny_looped_clip_survives_full_pitch() {
        for frames in 1..6 {
            let a = flat(frames, 0.5);
            let mut p = Player::default();
            set_slots(&mut p, vec![Some(shaped(&a, true, 24.0, &[]))]);
            press_loop(&mut p, 0, &a);
            assert!(run(&mut p, 4800) > 0.1);
        }
    }

    #[test]
    fn envelopes_read_between_their_points() {
        assert_eq!(envelope_at(&[], 3.0), 1.0);
        let e = points(&[(1.0, 0.0), (2.0, 1.0), (2.0, 0.5), (3.0, 1.5)]);
        for (t, want) in [(0.0, 0.0), (1.0, 0.0), (1.5, 0.5), (2.0, 0.5), (2.5, 1.0), (3.0, 1.5), (9.0, 1.5)] {
            assert!((envelope_at(&e, t) - want).abs() < 1e-6, "at {t}");
        }
    }

    #[test]
    fn an_envelope_shapes_every_pass_of_a_loop() {
        let a = flat(4800, 0.5);
        let mut p = Player::default();
        set_slots(&mut p, vec![Some(shaped(&a, true, 0.0, &[(0.0, 1.0), (0.05, 1.0), (0.05, 0.0)]))]);
        press_loop(&mut p, 0, &a);
        let out = block(&mut p, 9600);
        let l = |f: usize| out[2 * f];
        assert!((l(1200) - 0.5).abs() < 1e-3 && l(3600).abs() < 1e-6, "loud half, silent half");
        assert!((l(6000) - 0.5).abs() < 1e-3 && l(8400).abs() < 1e-6, "and again on the next pass");
    }

    #[test]
    fn pitch_and_envelope_default_check_and_tidy() {
        let j: Clip = serde_json::from_str(r#"{"name":"x","file":"y"}"#).unwrap();
        assert_eq!(j, Clip { name: "x".into(), file: "y".into(), ..Default::default() });
        let text = serde_json::to_string(&j).unwrap();
        assert!(!text.contains("pitch") && !text.contains("envelope"), "defaults are not stored");
        let with = |pitch, env: &[(f32, f32)]| Clip { pitch, envelope: points(env), ..j.clone() };
        assert!(with(-24.0, &[(0.0, 2.0), (1.0, 0.0), (1.0, 1.0)]).check().is_ok());
        assert!(with(24.5, &[]).check().is_err());
        assert!(with(f32::NAN, &[]).check().is_err());
        assert!(with(0.0, &[(1.0, 1.0), (0.5, 1.0)]).check().is_err(), "out of order");
        assert!(with(0.0, &[(0.0, 2.1)]).check().is_err());
        assert!(with(0.0, &[(0.0, 1.0); MAX_ENVELOPE + 1]).check().is_err());
        let mut c = with(99.0, &[(2.0, 5.0), (-1.0, -1.0), (f32::NAN, 1.0)]);
        c.tidy();
        assert_eq!(c, with(24.0, &[(0.0, 0.0), (2.0, 2.0)]));
        assert!(c.check().is_ok());
    }

    #[test]
    fn peaks_cover_the_whole_sound() {
        let mut data = vec![0f32; 2000];
        data[1999] = -0.75;
        let a = Audio { rate: 48_000, data };
        let p = a.peaks(400);
        assert!(p.len() <= 400 && p[0] == 0.0 && *p.last().unwrap() == 0.75);
        assert_eq!(Audio { rate: 48_000, data: vec![] }.peaks(400).len(), 0);
    }
}
