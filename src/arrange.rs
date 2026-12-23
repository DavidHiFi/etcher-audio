//! The Arrangement view, as in Live: sounds laid out on a timeline, one lane
//! per track, played by a transport with a loop brace, plus volume and pan
//! automation drawn on each track. Positions are in beats, so a tempo change
//! moves the whole timeline with it; each sound plays at its own speed.
//!
//! The page edits the session (each track's `arr`, `auto_vol`, `auto_pan`,
//! and the session's `arr_loop`); the app hands the decoded sounds to the
//! mixer as an [`ArrCmd::Table`]. The mixer calls [`ArrPlayer::begin`] once
//! per block, then [`ArrPlayer::mix`] per track. Nothing here allocates on
//! the mixer thread except when a table arrives.

use crate::clips::Audio;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Most sounds on one track's lane.
pub const MAX_CLIPS: usize = 1024;
/// The timeline's end: 999 bars of 4 beats.
pub const MAX_BEATS: f64 = 4.0 * 999.0;
/// Most automation points on one lane.
pub const MAX_POINTS: usize = 4096;
/// The shortest sound on the timeline: a 64th note.
pub const MIN_LEN: f64 = 1.0 / 16.0;
/// Fade at each sound's edges and on play and stop, so nothing clicks.
const EDGE_SECS: f64 = 0.002;
const FADE_MS: f64 = 4.0;

fn one() -> f32 {
    1.0
}
fn yes() -> bool {
    true
}
fn is_one(v: &f32) -> bool {
    *v == 1.0
}
fn is_zero(v: &f64) -> bool {
    *v == 0.0
}
fn is_false(b: &bool) -> bool {
    !*b
}
fn is_true(b: &bool) -> bool {
    *b
}

/// One sound placed on a track's lane.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ArrClip {
    /// Stays the same through moves, so the page can follow it.
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The sound, as a session clip names it.
    pub file: String,
    /// Where it starts, in beats from the start of the song.
    pub start: f64,
    /// How long it plays, in beats.
    pub len: f64,
    /// Seconds into the sound where it starts playing (trimmed start).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: f64,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub gain: f32,
    /// Plays the sound again from its start when the clip runs past its end.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub looped: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mute: bool,
}

impl ArrClip {
    pub fn check(&self) -> Result<(), String> {
        if self.id.trim().is_empty() || self.id.len() > 64 {
            return Err("an arrangement clip needs a short id".into());
        }
        if self.file.trim().is_empty() {
            return Err(format!("arrangement clip \"{}\" has no sound", self.name));
        }
        if !self.start.is_finite() || self.start < 0.0 || self.start > MAX_BEATS {
            return Err(format!("arrangement clip \"{}\" starts outside the song", self.name));
        }
        if !self.len.is_finite() || self.len < MIN_LEN || self.start + self.len > MAX_BEATS + 1e-9 {
            return Err(format!("arrangement clip \"{}\" is too short or runs past the end", self.name));
        }
        if !self.offset.is_finite() || self.offset < 0.0 {
            return Err(format!("arrangement clip \"{}\" starts before its sound", self.name));
        }
        if !self.gain.is_finite() || !(0.0..=2.0).contains(&self.gain) {
            return Err(format!("arrangement clip \"{}\" volume is out of range", self.name));
        }
        Ok(())
    }
}

/// One automation point: a value at a beat.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct AutoPoint {
    pub b: f64,
    pub v: f32,
}

/// Check an automation lane and put it in time order.
pub fn tidy_points(p: &mut Vec<AutoPoint>, lo: f32, hi: f32) -> Result<(), String> {
    if p.len() > MAX_POINTS {
        return Err(format!("an automation lane holds at most {MAX_POINTS} points"));
    }
    for x in p.iter_mut() {
        if !x.b.is_finite() || !x.v.is_finite() {
            return Err("an automation point is not a number".into());
        }
        x.b = x.b.clamp(0.0, MAX_BEATS);
        x.v = x.v.clamp(lo, hi);
    }
    p.sort_by(|a, b| a.b.total_cmp(&b.b));
    Ok(())
}

/// The loop brace.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ArrLoop {
    #[serde(default)]
    pub on: bool,
    #[serde(default)]
    pub start: f64,
    #[serde(default = "sixteen")]
    pub len: f64,
}

fn sixteen() -> f64 {
    16.0
}

impl Default for ArrLoop {
    fn default() -> Self {
        ArrLoop { on: false, start: 0.0, len: 16.0 }
    }
}

impl ArrLoop {
    pub fn is_default(&self) -> bool {
        *self == ArrLoop::default()
    }
    pub fn check(&self) -> Result<(), String> {
        if !self.start.is_finite() || !self.len.is_finite() || self.start < 0.0 || self.len < MIN_LEN || self.start + self.len > MAX_BEATS + 1e-9 {
            return Err("the loop brace must sit inside the song and be at least a 64th long".into());
        }
        Ok(())
    }
}

/// Value of an automation lane at a beat: straight lines between points,
/// held flat before the first and after the last.
pub fn auto_at(p: &[AutoPoint], b: f64) -> Option<f32> {
    let first = p.first()?;
    if b <= first.b {
        return Some(first.v);
    }
    let i = p.partition_point(|x| x.b <= b);
    if i >= p.len() {
        return Some(p[p.len() - 1].v);
    }
    let (a, c) = (p[i - 1], p[i]);
    let span = c.b - a.b;
    if span <= 0.0 {
        return Some(c.v);
    }
    Some(a.v + (c.v - a.v) * ((b - a.b) / span) as f32)
}

// ------------------------------------------------------------ the player

/// One sound as the mixer plays it.
#[derive(Clone)]
pub struct Placed {
    pub start: f64,
    pub len: f64,
    pub offset: f64,
    pub gain: f32,
    pub looped: bool,
    pub audio: Arc<Audio>,
}

/// One track's lane as the mixer plays it: sounds by start time, plus its
/// automation.
#[derive(Clone, Default)]
pub struct Lane {
    pub clips: Vec<Placed>,
    pub vol: Vec<AutoPoint>,
    pub pan: Vec<AutoPoint>,
}

/// What the page asks the transport to do.
pub enum ArrCmd {
    /// Every track's lane and the loop brace, sent whenever they change.
    Table { lanes: HashMap<String, Lane>, lp: ArrLoop },
    /// Play from the start marker.
    Play,
    /// Stop; stopping again sends the marker back to the start (or the
    /// loop's start when the loop is on), as in Live.
    Stop,
    /// Move the start marker, and the playhead when playing.
    Seek(f64),
    /// Session clips launched on these tracks stop overriding the timeline.
    Back,
    /// A session clip was launched on this track: its lane goes quiet until
    /// Back to Arrangement.
    Override(String),
}

/// What the page shows of the transport.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct ArrLive {
    pub playing: bool,
    /// Playhead, in beats.
    pub beat: f64,
    /// Start marker, in beats.
    pub marker: f64,
    /// Tracks a session clip has taken over (Back to Arrangement lights).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub over: Vec<String>,
}

/// One stretch of the block at a steady beat rate: (first frame, frames,
/// beat at the first frame). A loop wrap splits a block in two.
type Seg = (usize, usize, f64);

pub struct ArrPlayer {
    lanes: HashMap<String, Lane>,
    lp: ArrLoop,
    playing: bool,
    beat: f64,
    marker: f64,
    over: HashSet<String>,
    /// Transport fade: level at the block's first frame and change per frame.
    env: f32,
    env_step: f32,
    stopping: bool,
    /// This block, set by `begin`.
    segs: [Seg; 2],
    nsegs: usize,
    /// Beats per frame and seconds per beat this block.
    bpf: f64,
    spb: f64,
    /// Beat at the block's start, for automation.
    block_beat: f64,
    /// The song has jumped back to its loop start since it was last placed.
    wrapped: bool,
}

impl Default for ArrPlayer {
    fn default() -> Self {
        ArrPlayer {
            lanes: HashMap::new(),
            lp: ArrLoop::default(),
            playing: false,
            beat: 0.0,
            marker: 0.0,
            over: HashSet::new(),
            env: 0.0,
            env_step: 0.0,
            stopping: false,
            segs: [(0, 0, 0.0); 2],
            nsegs: 0,
            bpf: 0.0,
            spb: 0.5,
            block_beat: 0.0,
            wrapped: false,
        }
    }
}

impl ArrPlayer {
    pub fn apply(&mut self, cmd: ArrCmd) {
        match cmd {
            ArrCmd::Table { lanes, lp } => {
                self.lanes = lanes;
                self.lp = lp;
            }
            ArrCmd::Play => {
                if !self.playing || self.stopping {
                    self.beat = self.marker;
                    self.wrapped = false;
                    self.playing = true;
                    self.stopping = false;
                    self.env = 0.0;
                }
            }
            ArrCmd::Stop => {
                if self.playing && !self.stopping {
                    self.stopping = true;
                } else if !self.playing {
                    self.marker = if self.lp.on { self.lp.start } else { 0.0 };
                    self.beat = self.marker;
                    self.wrapped = false;
                }
            }
            ArrCmd::Seek(b) => {
                let b = if b.is_finite() { b.clamp(0.0, MAX_BEATS) } else { 0.0 };
                self.marker = b;
                if self.playing && !self.stopping {
                    // A jump fades in again rather than clicking.
                    self.beat = b;
                    self.wrapped = false;
                    self.env = 0.0;
                } else {
                    self.beat = b;
                    self.wrapped = false;
                }
            }
            ArrCmd::Back => self.over.clear(),
            ArrCmd::Override(t) => {
                if self.lanes.get(&t).map_or(false, |l| !l.clips.is_empty()) {
                    self.over.insert(t);
                }
            }
        }
    }

    pub fn live(&self) -> ArrLive {
        let mut over: Vec<String> = self.over.iter().cloned().collect();
        over.sort();
        ArrLive { playing: self.playing && !self.stopping, beat: self.beat, marker: self.marker, over }
    }

    /// Lay out the coming block of `n` frames: where in the song each frame
    /// falls, and the transport fade. Called once per block before any
    /// track mixes.
    pub fn begin(&mut self, n: usize, rate: u32, bpm: f32) {
        self.nsegs = 0;
        self.block_beat = self.beat;
        self.wrapped &= self.lp.on && self.beat >= self.lp.start;
        if !self.playing || n == 0 {
            return;
        }
        let rate = rate.max(1) as f64;
        let bpm = (bpm as f64).clamp(20.0, 999.0);
        self.spb = 60.0 / bpm;
        self.bpf = bpm / 60.0 / rate;
        let de = (1000.0 / (FADE_MS * rate)) as f32;
        self.env_step = if self.stopping { -de } else { de };
        let lp_end = self.lp.start + self.lp.len;
        let looping = self.lp.on && self.lp.len >= MIN_LEN && self.beat < lp_end;
        let end = self.beat + n as f64 * self.bpf;
        if looping && end >= lp_end {
            let first = (((lp_end - self.beat) / self.bpf).ceil() as usize).min(n);
            self.segs[0] = (0, first, self.beat);
            let mut k = 1;
            if first < n {
                self.segs[1] = (first, n - first, self.lp.start);
                k = 2;
            }
            self.nsegs = k;
            self.wrapped = true;
            self.beat = self.lp.start + (n - first) as f64 * self.bpf;
        } else {
            self.segs[0] = (0, n, self.beat);
            self.nsegs = 1;
            self.beat = end.min(MAX_BEATS);
            if self.beat >= MAX_BEATS {
                self.stopping = true;
            }
        }
    }

    /// Finish the block: settle the transport fade.
    pub fn end(&mut self, n: usize) {
        if !self.playing {
            return;
        }
        self.env = (self.env + self.env_step * n as f32).clamp(0.0, 1.0);
        if self.stopping && self.env <= 0.0 {
            self.playing = false;
            self.stopping = false;
            self.beat = self.marker;
        }
    }

    fn quiet(&self, track: &str) -> bool {
        self.nsegs == 0 || self.over.contains(track)
    }

    /// Does anything on this track's lane sound in the coming block?
    pub fn sounding(&self, track: &str) -> bool {
        if self.quiet(track) {
            return false;
        }
        let Some(l) = self.lanes.get(track) else { return false };
        self.segs[..self.nsegs].iter().any(|&(_, cnt, b0)| {
            let b1 = b0 + cnt as f64 * self.bpf;
            l.clips.iter().any(|c| c.start < b1 && c.start + c.len > b0)
        })
    }

    /// The track's automated volume and pan for every frame of this block,
    /// while playing. False for a line the track does not have (or while the
    /// song is not driving it): the strip's own setting holds then.
    pub fn auto(&self, track: &str, frames: usize, late: u32, vol: &mut Vec<f32>, pan: &mut Vec<f32>) -> (bool, bool) {
        if self.quiet(track) {
            return (false, false);
        }
        match self.lanes.get(track) {
            Some(l) => (self.auto_line(&l.vol, frames, late, vol), self.auto_line(&l.pan, frames, late, pan)),
            None => (false, false),
        }
    }

    /// `late` is how many frames ago the sound at the fader left the song.
    fn auto_line(&self, p: &[AutoPoint], frames: usize, late: u32, out: &mut Vec<f32>) -> bool {
        if p.is_empty() {
            return false;
        }
        out.clear();
        let back = late as f64 * self.bpf;
        // Just after a jump to the loop's start, the sound still coming out is
        // from the loop's end.
        let split = |&(f0, cnt, b0): &Seg| {
            let b = b0 - back;
            let k = if self.wrapped && b < self.lp.start && self.bpf > 0.0 { (((self.lp.start - b) / self.bpf).ceil() as usize).min(cnt) } else { 0 };
            [(f0, k, b + self.lp.len), (f0 + k, cnt - k, b + k as f64 * self.bpf)]
        };
        for (f0, cnt, b0) in self.segs[..self.nsegs].iter().flat_map(split) {
            let hold = auto_at(p, b0).unwrap_or(0.0);
            out.resize(f0.min(frames), out.last().copied().unwrap_or(hold));
            let at = |f: usize| b0 + f as f64 * self.bpf;
            let mut f = 0;
            while f < cnt && out.len() < frames {
                // One straight piece at a time: from here to the next point.
                let b = at(f);
                let i = p.partition_point(|x| x.b <= b);
                let end = match p.get(i) {
                    Some(next) if self.bpf > 0.0 => (((next.b - b0) / self.bpf).ceil().max(0.0) as usize).clamp(f + 1, cnt),
                    _ => cnt,
                };
                let end = end.min(f + (frames - out.len()));
                if i == 0 || i == p.len() {
                    let v = if i == 0 { p[0].v } else { p[i - 1].v };
                    out.resize(out.len() + (end - f), v);
                } else {
                    let (a, c) = (p[i - 1], p[i]);
                    let slope = (c.v - a.v) as f64 / (c.b - a.b);
                    out.extend((f..end).map(|f| (a.v as f64 + (at(f) - a.b) * slope) as f32));
                }
                f = end;
            }
        }
        let last = out.last().copied().or_else(|| auto_at(p, self.block_beat)).unwrap_or(0.0);
        out.resize(frames, last);
        true
    }

    /// Add the track's timeline sound for this block into `out` (stereo).
    pub fn mix(&self, track: &str, out: &mut [f32], rate: u32) {
        if self.quiet(track) {
            return;
        }
        let Some(l) = self.lanes.get(track) else { return };
        let frames = out.len() / 2;
        let rate_f = rate.max(1) as f64;
        for &(f0, cnt, b0) in &self.segs[..self.nsegs] {
            let cnt = cnt.min(frames.saturating_sub(f0));
            if cnt == 0 {
                continue;
            }
            let b1 = b0 + cnt as f64 * self.bpf;
            for c in &l.clips {
                if c.start >= b1 {
                    break;
                }
                let c_end = c.start + c.len;
                if c_end <= b0 {
                    continue;
                }
                let n = c.audio.frames();
                if n == 0 || c.gain == 0.0 {
                    continue;
                }
                // Frames of this stretch the clip covers.
                let fa = if c.start > b0 { ((c.start - b0) / self.bpf).ceil() as usize } else { 0 }.min(cnt);
                let fb = (((c_end - b0) / self.bpf).ceil() as usize).min(cnt);
                if fa >= fb {
                    continue;
                }
                let ar = c.audio.rate.max(1) as f64;
                let step = ar / rate_f;
                let beat_a = b0 + fa as f64 * self.bpf;
                let mut pos = (c.offset + (beat_a - c.start) * self.spb) * ar;
                // Seconds since the clip began and until it ends, for the
                // edge fades.
                let mut t_in = (beat_a - c.start) * self.spb;
                let mut t_out = (c_end - beat_a) * self.spb;
                let dt = 1.0 / rate_f;
                let d = &c.audio.data;
                let nf = n as f64;
                let mut env = self.env + self.env_step * (f0 + fa) as f32;
                for f in (f0 + fa)..(f0 + fb) {
                    let e = env.clamp(0.0, 1.0);
                    env += self.env_step;
                    let edge = (t_in.min(t_out) / EDGE_SECS).min(1.0) as f32;
                    t_in += dt;
                    t_out -= dt;
                    let mut p = pos;
                    pos += step;
                    if p >= nf {
                        if !c.looped {
                            continue;
                        }
                        p %= nf;
                    }
                    let i = p as usize;
                    let t = (p - i as f64) as f32;
                    let j = if i + 1 < n { i + 1 } else if c.looped { 0 } else { i };
                    let g = c.gain * e * edge;
                    out[2 * f] += (d[2 * i] + (d[2 * j] - d[2 * i]) * t) * g;
                    out[2 * f + 1] += (d[2 * i + 1] + (d[2 * j + 1] - d[2 * i + 1]) * t) * g;
                }
            }
        }
    }

    /// Forget tracks that are gone.
    pub fn prune(&mut self, keep: &dyn Fn(&str) -> bool) {
        self.lanes.retain(|k, _| keep(k));
        self.over.retain(|k| keep(k));
    }
}

/// Sort a lane's sounds by start so the mixer can stop looking early.
pub fn sort_lane(clips: &mut [Placed]) {
    clips.sort_by(|a, b| a.start.total_cmp(&b.start));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dc(frames: usize, rate: u32) -> Arc<Audio> {
        Arc::new(Audio { rate, data: vec![0.5; frames * 2] })
    }

    fn table(p: &mut ArrPlayer, clips: Vec<Placed>, lp: ArrLoop) {
        let mut lanes = HashMap::new();
        lanes.insert("a".to_string(), Lane { clips, vol: vec![], pan: vec![] });
        p.apply(ArrCmd::Table { lanes, lp });
    }

    fn block(p: &mut ArrPlayer, n: usize) -> Vec<f32> {
        let mut out = vec![0.0; n * 2];
        p.begin(n, 48_000, 120.0);
        p.mix("a", &mut out, 48_000);
        p.end(n);
        out
    }

    fn lines(p: &mut ArrPlayer, vol: &[(f64, f32)], pan: &[(f64, f32)], lp: ArrLoop) {
        let pts = |l: &[(f64, f32)]| l.iter().map(|&(b, v)| AutoPoint { b, v }).collect::<Vec<_>>();
        let lanes = HashMap::from([("a".to_string(), Lane { clips: vec![], vol: pts(vol), pan: pts(pan) })]);
        p.apply(ArrCmd::Table { lanes, lp });
        p.apply(ArrCmd::Play);
    }

    fn volumes(p: &mut ArrPlayer, blocks: usize, n: usize) -> Vec<f32> {
        let (mut all, mut v, mut q) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..blocks {
            p.begin(n, 48_000, 120.0);
            assert!(p.auto("a", n, 0, &mut v, &mut q).0);
            assert_eq!(v.len(), n);
            all.extend_from_slice(&v);
            p.end(n);
        }
        all
    }

    #[test]
    fn automation_lands_on_the_exact_sample_at_any_block_size() {
        // 24000 frames a beat: a step at frame 1000, then a slope to 7000.
        let vol = [(0.0, 1.0), (1000.0 / 24_000.0, 1.0), (1000.0 / 24_000.0, 0.25), (7000.0 / 24_000.0, 0.75)];
        for n in [64, 256, 480, 4096] {
            let mut p = ArrPlayer::default();
            lines(&mut p, &vol, &[], ArrLoop::default());
            let v = volumes(&mut p, 8192usize.div_ceil(n), n);
            assert_eq!(v[998], 1.0, "block {n}");
            assert!((v[1001] - 0.25).abs() < 1e-3, "block {n}: the step is late: {}", v[1001]);
            assert!((v[4000] - 0.5).abs() < 1e-4, "block {n}: half way up the slope");
            assert!((v[7001] - 0.75).abs() < 1e-4 && v[8000] == 0.75, "block {n}");
        }
    }

    #[test]
    fn automation_waits_for_sound_that_is_late_even_across_the_loop() {
        let mut p = ArrPlayer::default();
        let lp = ArrLoop { on: true, start: 0.0, len: 6000.0 / 24_000.0 };
        lines(&mut p, &[(0.0, 0.0), (0.25, 1.0)], &[], lp);
        let (mut v, mut q, mut all) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..4 {
            p.begin(2048, 48_000, 120.0);
            p.auto("a", 2048, 600, &mut v, &mut q);
            all.extend_from_slice(&v);
            p.end(2048);
        }
        assert!((all[3600] - 0.5).abs() < 1e-3, "600 frames behind the song: {}", all[3600]);
        assert!((all[6599] - 1.0).abs() < 1e-3, "the loop's last sound still has its own level: {}", all[6599]);
        assert!(all[6602] < 0.001, "{}", all[6602]);
    }

    #[test]
    fn automation_follows_the_loop_inside_a_block() {
        let mut p = ArrPlayer::default();
        let lp = ArrLoop { on: true, start: 0.0, len: 6000.0 / 24_000.0 };
        lines(&mut p, &[(0.0, 0.0), (0.25, 1.0)], &[], lp);
        let v = volumes(&mut p, 2, 4096);
        assert!((v[5999] - 1.0).abs() < 1e-3, "{}", v[5999]);
        assert!(v[6001] < 0.001, "back at the loop's start: {}", v[6001]);
        assert!((v[7500] - 0.25).abs() < 1e-3);
    }

    #[test]
    fn plays_only_while_the_clip_is_under_the_playhead() {
        let mut p = ArrPlayer::default();
        // 120 bpm at 48 kHz: one beat is 24000 frames.
        table(&mut p, vec![Placed { start: 1.0, len: 1.0, offset: 0.0, gain: 1.0, looped: true, audio: dc(48_000, 48_000) }], ArrLoop::default());
        p.apply(ArrCmd::Play);
        let a = block(&mut p, 24_000);
        assert!(a.iter().all(|x| *x == 0.0), "silent before the clip");
        let b = block(&mut p, 24_000);
        assert!(b[24_000] > 0.4, "plays in the middle of the clip");
        let c = block(&mut p, 24_000);
        assert!(c.iter().all(|x| *x == 0.0), "silent after the clip");
    }

    #[test]
    fn loop_brace_wraps_the_playhead() {
        let mut p = ArrPlayer::default();
        table(&mut p, vec![], ArrLoop { on: true, start: 0.0, len: 1.0 });
        p.apply(ArrCmd::Play);
        p.begin(36_000, 48_000, 120.0);
        p.end(36_000);
        assert!((p.live().beat - 0.5).abs() < 1e-6, "wrapped to half a beat, got {}", p.live().beat);
    }

    #[test]
    fn stop_fades_then_returns_to_marker_and_second_stop_goes_home() {
        let mut p = ArrPlayer::default();
        table(&mut p, vec![], ArrLoop::default());
        p.apply(ArrCmd::Seek(8.0));
        p.apply(ArrCmd::Play);
        block(&mut p, 4800);
        p.apply(ArrCmd::Stop);
        block(&mut p, 4800);
        assert!(!p.live().playing);
        assert_eq!(p.live().beat, 8.0);
        p.apply(ArrCmd::Stop);
        assert_eq!(p.live().beat, 0.0);
    }

    #[test]
    fn session_launch_overrides_until_back() {
        let mut p = ArrPlayer::default();
        table(&mut p, vec![Placed { start: 0.0, len: 4.0, offset: 0.0, gain: 1.0, looped: true, audio: dc(4800, 48_000) }], ArrLoop::default());
        p.apply(ArrCmd::Play);
        p.apply(ArrCmd::Override("a".into()));
        let a = block(&mut p, 4800);
        assert!(a.iter().all(|x| *x == 0.0));
        p.apply(ArrCmd::Back);
        let b = block(&mut p, 4800);
        assert!(b.iter().any(|x| *x > 0.4));
    }

    #[test]
    fn automation_is_straight_lines_held_at_the_ends() {
        let p = [AutoPoint { b: 0.0, v: 0.0 }, AutoPoint { b: 4.0, v: 1.0 }];
        assert_eq!(auto_at(&p, -1.0), Some(0.0));
        assert_eq!(auto_at(&p, 2.0), Some(0.5));
        assert_eq!(auto_at(&p, 9.0), Some(1.0));
        assert_eq!(auto_at(&[], 1.0), None);
    }

    #[test]
    fn clip_check_rejects_bad_numbers() {
        let mut c = ArrClip { id: "x".into(), name: "x".into(), file: "x.wav".into(), start: 0.0, len: 4.0, offset: 0.0, gain: 1.0, looped: true, color: String::new(), mute: false };
        assert!(c.check().is_ok());
        c.len = 0.0;
        assert!(c.check().is_err());
        c.len = f64::NAN;
        assert!(c.check().is_err());
    }
}
