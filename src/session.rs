//! The mixer session, laid out the way Ableton lays out a set: tracks that
//! each listen to one source, return tracks fed by sends, and a master that
//! plays to the main output. One engine thread runs it, and edits swap in
//! while it plays, so moving a fader or re-routing a track never stops the
//! sound.

use crate::applog;
use crate::asio;
use crate::fx::{self, Bank, ChainLive};
use crate::own;
use crate::pool;
use crate::probe;
use crate::procs;
use crate::router::{self, Resampler, RouterCfg, SourceSpec};
use crate::vdev::{self, Kind};
use crate::wasapi::{self, Capture, Flow, Render};
use crate::wav;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

fn one() -> f32 {
    1.0
}
fn yes() -> bool {
    true
}
fn to_master() -> String {
    "master".into()
}
fn two() -> u32 {
    2
}
fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}
fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}
fn audio() -> String {
    "audio".into()
}
fn is_audio(k: &str) -> bool {
    k.is_empty() || k == "audio"
}
fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

// ------------------------------------------------------------------ the model

/// A track's or return's level into one return track.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Send {
    #[serde(default)]
    pub level: f32,
    /// Taken before the fader and pan, so the send stays when the track is
    /// turned down. Off takes it after, the Ableton default.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pre: bool,
    /// Switched off without losing its level, for a one-press button like
    /// "mic into voice chat".
    #[serde(default, skip_serializing_if = "is_false")]
    pub off: bool,
}

/// One sound coming in: a mic, an app, or everything on a device.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Track {
    pub id: String,
    pub name: String,
    /// Strip width in the mixer, in pixels. 0 is the standard width.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub width: u32,
    /// "audio" (the default, left out of the file) or "midi". A MIDI track
    /// plays the first plugin of its effects chain from a MIDI port, and its
    /// own input is silence.
    #[serde(default = "audio", skip_serializing_if = "is_audio")]
    pub kind: String,
    /// MIDI tracks: the port to listen to, empty for every port.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub midi_from: String,
    /// MIDI tracks: the channel to listen to, 1 to 16, 0 for every channel.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub midi_channel: u8,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// Audio From. None is an empty track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<SourceSpec>,
    /// Which inputs of the source: empty for all (the first two), "left",
    /// "right", one input "1" to "8", or a pair "1/2" to "7/8".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub input: String,
    /// Whether the mic mute silences this track. Empty means a recording
    /// device does and anything else doesn't; an ASIO input carries every
    /// source at once, so its mic track says so here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic: Option<bool>,
    /// Monitor In plays the source; Off keeps it silent but still records.
    #[serde(default = "yes")]
    pub monitor: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effects: String,
    /// Fader, 0 to LEVEL_MAX (4 is about +12 dB).
    #[serde(default = "one")]
    pub volume: f32,
    /// -1 hard left, 0 centre, 1 hard right.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pan: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    /// Group strip this track plays through, empty for none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// Track Delay, as in Live: holds the strip back by this many
    /// milliseconds (0 to 1000), sends included.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub delay_ms: f32,
    /// Lowest delay: never held back to line up with slower tracks when
    /// delay compensation is on. For a live microphone and the return it
    /// plays through.
    #[serde(default, skip_serializing_if = "is_false")]
    pub low_delay: bool,
    #[serde(default)]
    pub arm: bool,
    /// Audio To: "master", "none" (sends only), or "device:<name>".
    #[serde(default = "to_master")]
    pub to: String,
    /// Level into each return track, by return id.
    #[serde(default)]
    pub sends: BTreeMap<String, Send>,
    /// Clip slots, top to bottom, like Live's Session view. None is an empty
    /// slot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<Option<crate::clips::Clip>>,
    /// Sounds on this track's Arrangement lane, by start time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arr: Vec<crate::arrange::ArrClip>,
    /// Arrangement volume automation (fader level at a beat).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_vol: Vec<crate::arrange::AutoPoint>,
    /// Arrangement pan automation (-1 to 1 at a beat).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_pan: Vec<crate::arrange::AutoPoint>,
}

impl Track {
    pub fn is_midi(&self) -> bool {
        self.kind == "midi"
    }
}

/// A return track: a shared effects bus that tracks send into, like
/// "Voice chat" playing to Discord's input.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Return {
    pub id: String,
    pub name: String,
    /// Strip width in the mixer, in pixels. 0 is the standard width.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub width: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effects: String,
    #[serde(default = "one")]
    pub volume: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pan: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    /// Group strip this return plays through, empty for none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// Track Delay, as in Live: holds the strip back by this many
    /// milliseconds (0 to 1000), sends included.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub delay_ms: f32,
    /// Lowest delay: never held back to line up with slower tracks when
    /// delay compensation is on. For a live microphone and the return it
    /// plays through.
    #[serde(default, skip_serializing_if = "is_false")]
    pub low_delay: bool,
    #[serde(default)]
    pub arm: bool,
    /// "master" or "device:<name>".
    #[serde(default = "to_master")]
    pub to: String,
}

/// A group track: a folder strip its member tracks play through, with its
/// own fader, effects and output, like Live's group track. Members keep
/// their sends; a grouped track's own output is replaced by the group.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Group {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub width: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effects: String,
    #[serde(default = "one")]
    pub volume: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pan: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub delay_ms: f32,
    #[serde(default)]
    pub arm: bool,
    /// Folded in the Session view (members hidden). Saved with the set.
    #[serde(default, skip_serializing_if = "is_false")]
    pub collapsed: bool,
    #[serde(default = "to_master")]
    pub to: String,
}

/// The master track: everything ends here and plays to the main output.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Master {
    /// A playing device's name, "default" for the Windows default, or empty
    /// for nowhere.
    #[serde(default)]
    pub to: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effects: String,
    #[serde(default = "one")]
    pub volume: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pan: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub arm: bool,
}

impl Default for Master {
    fn default() -> Self {
        Master { to: "default".into(), effects: String::new(), volume: 1.0, pan: 0.0, mute: false, arm: false }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Session {
    #[serde(default = "two")]
    pub version: u32,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub returns: Vec<Return>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub master: Master,
    /// Etcher-owned endpoint-to-endpoint channel routing.
    #[serde(default, skip_serializing_if = "crate::routing_graph::RoutingGraph::is_empty")]
    pub routing: crate::routing_graph::RoutingGraph,
    /// Scene rows: firing one plays every track's clip in that row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scenes: Vec<crate::clips::Scene>,
    /// The Arrangement's loop brace.
    #[serde(default, skip_serializing_if = "crate::arrange::ArrLoop::is_default")]
    pub arr_loop: crate::arrange::ArrLoop,
}

impl Default for Session {
    fn default() -> Self {
        Session { version: 2, tracks: Vec::new(), returns: Vec::new(), groups: Vec::new(), master: Master::default(), routing: crate::routing_graph::RoutingGraph::default(), scenes: Vec::new(), arr_loop: Default::default() }
    }
}

pub const MASTER: &str = "master";
/// Highest fader or send level, as a gain: about +12 dB.
pub const LEVEL_MAX: f32 = 4.0;
/// The longest Track Delay, in milliseconds.
pub const DELAY_MAX_MS: f32 = 1000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Pick {
    All,
    One(usize),
    Pair(usize),
}

fn pick(input: &str) -> Option<Pick> {
    match input.trim() {
        "" | "all" => Some(Pick::All),
        "left" => Some(Pick::One(0)),
        "right" => Some(Pick::One(1)),
        s => {
            if let Some((a, b)) = s.split_once('/') {
                let (a, b): (usize, usize) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
                (a >= 1 && b == a + 1 && b <= 32).then_some(Pick::Pair(a - 1))
            } else {
                let a: usize = s.parse().ok()?;
                (1..=32).contains(&a).then_some(Pick::One(a - 1))
            }
        }
    }
}

/// What a track or return plays into.
#[derive(Debug, PartialEq)]
enum Dest<'a> {
    Master,
    Nowhere,
    Device(&'a str),
}

/// A device name without the optional "device:" in front.
fn bare(to: &str) -> &str {
    let t = to.trim();
    t.strip_prefix("device:").map(str::trim).unwrap_or(t)
}

/// Point a strip's one main output at `dev` (or break it when `level` is
/// None) and set its fader. Gives back the device it left, if it moved.
fn aim(to: &mut String, volume: &mut f32, dev: &str, master_dev: &str, level: Option<f32>) -> Option<String> {
    let now = match dest(to) {
        Some(Dest::Master) => Some(master_dev.to_string()),
        Some(Dest::Device(d)) => Some(d.to_string()),
        _ => None,
    }
    .filter(|d| !d.is_empty());
    let here = now.as_deref() == Some(dev);
    let Some(l) = level else {
        if here {
            *to = "none".into();
        }
        return None;
    };
    if !here {
        *to = if dev == master_dev { MASTER.into() } else { format!("device:{dev}") };
    }
    *volume = l;
    if here { None } else { now }
}

fn dest(to: &str) -> Option<Dest<'_>> {
    match to.trim() {
        "master" => Some(Dest::Master),
        "none" | "" => Some(Dest::Nowhere),
        s => s.strip_prefix("device:").map(str::trim).filter(|d| !d.is_empty()).map(Dest::Device),
    }
}

impl Session {
    pub fn check(&self) -> Result<(), String> {
        if self.version > 2 {
            return Err(format!("That session is version {}, made by a newer Etcher. Update Etcher to use it.", self.version));
        }
        self.arr_loop.check()?;
        let lv = |v: f32| (0.0..=LEVEL_MAX).contains(&v);
        let pn = |v: f32| (-1.0..=1.0).contains(&v);
        let mut ids = HashSet::new();
        ids.insert(MASTER);
        for g in &self.groups {
            if g.id.trim().is_empty() || !ids.insert(g.id.as_str()) {
                return Err(format!("group \"{}\" needs its own id", g.name));
            }
            if g.name.trim().is_empty() {
                return Err("every group needs a name".into());
            }
            if !lv(g.volume) || !pn(g.pan) {
                return Err(format!("group \"{}\": volume must be 0-4 and pan -1 to 1", g.name));
            }
            if !(0.0..=DELAY_MAX_MS).contains(&g.delay_ms) {
                return Err(format!("group \"{}\": delay must be 0 to 1000 ms", g.name));
            }
            if dest(&g.to).is_none() {
                return Err(format!("group \"{}\" plays to \"{}\", which isn't a place", g.name, g.to));
            }
        }
        let groups: HashSet<&str> = self.groups.iter().map(|g| g.id.as_str()).collect();
        for r in &self.returns {
            if r.id.trim().is_empty() || !ids.insert(r.id.as_str()) {
                return Err(format!("return \"{}\" needs its own id", r.name));
            }
            if r.name.trim().is_empty() {
                return Err("every return track needs a name".into());
            }
            if !lv(r.volume) || !pn(r.pan) {
                return Err(format!("return \"{}\": volume must be 0-4 and pan -1 to 1", r.name));
            }
            if !(0.0..=DELAY_MAX_MS).contains(&r.delay_ms) {
                return Err(format!("return \"{}\": delay must be 0 to 1000 ms", r.name));
            }
            if dest(&r.to).is_none() {
                return Err(format!("return \"{}\" plays to \"{}\", which isn't a place", r.name, r.to));
            }
            if !r.group.is_empty() && !groups.contains(r.group.as_str()) {
                return Err(format!("return \"{}\" is in a group that isn't there", r.name));
            }
        }
        let returns: HashSet<&str> = self.returns.iter().map(|r| r.id.as_str()).collect();
        for t in &self.tracks {
            if t.id.trim().is_empty() || !ids.insert(t.id.as_str()) {
                return Err(format!("track \"{}\" needs its own id", t.name));
            }
            if t.name.trim().is_empty() {
                return Err("every track needs a name".into());
            }
            if !lv(t.volume) || !pn(t.pan) {
                return Err(format!("track \"{}\": volume must be 0-4 and pan -1 to 1", t.name));
            }
            if !(0.0..=DELAY_MAX_MS).contains(&t.delay_ms) {
                return Err(format!("track \"{}\": delay must be 0 to 1000 ms", t.name));
            }
            if pick(&t.input).is_none() {
                return Err(format!("track \"{}\": \"{}\" isn't an input", t.name, t.input));
            }
            if !is_audio(&t.kind) && t.kind != "midi" {
                return Err(format!("track \"{}\": kind must be audio or midi, not \"{}\"", t.name, t.kind));
            }
            if t.midi_channel > 16 {
                return Err(format!("track \"{}\": MIDI channels run 1 to 16 (0 is every channel)", t.name));
            }
            if t.arr.len() > crate::arrange::MAX_CLIPS {
                return Err(format!("track \"{}\": at most {} sounds on its Arrangement lane", t.name, crate::arrange::MAX_CLIPS));
            }
            for c in &t.arr {
                c.check()?;
            }
            if t.auto_vol.len() > crate::arrange::MAX_POINTS || t.auto_pan.len() > crate::arrange::MAX_POINTS {
                return Err(format!("track \"{}\": too many automation points", t.name));
            }
            if t.auto_vol.iter().any(|p| !p.b.is_finite() || !lv(p.v)) || t.auto_pan.iter().any(|p| !p.b.is_finite() || !pn(p.v)) {
                return Err(format!("track \"{}\": an automation point is out of range", t.name));
            }
            if t.is_midi() && (t.from.is_some() || !t.input.is_empty() || !t.clips.is_empty()) {
                return Err(format!("track \"{}\" is a MIDI track, so it has no audio input or clips", t.name));
            }
            if !t.is_midi() && (!t.midi_from.is_empty() || t.midi_channel != 0) {
                return Err(format!("track \"{}\" is an audio track, so it has no MIDI port or channel", t.name));
            }
            if dest(&t.to).is_none() {
                return Err(format!("track \"{}\" plays to \"{}\", which isn't a place", t.name, t.to));
            }
            if !t.group.is_empty() && !groups.contains(t.group.as_str()) {
                return Err(format!("track \"{}\" is in a group that isn't there", t.name));
            }
            if let Some(f) = &t.from {
                if f.name().trim().is_empty() {
                    return Err(format!("track \"{}\" needs something to listen to", t.name));
                }
            }
            for (rid, s) in &t.sends {
                if !returns.contains(rid.as_str()) {
                    return Err(format!("track \"{}\" sends to a return that isn't there", t.name));
                }
                if !lv(s.level) {
                    return Err(format!("track \"{}\": send levels must be 0-4", t.name));
                }
            }
            if t.clips.len() > crate::clips::MAX_SLOTS {
                return Err(format!("track \"{}\" has more than {} clip slots", t.name, crate::clips::MAX_SLOTS));
            }
            for c in t.clips.iter().flatten() {
                c.check().map_err(|e| format!("track \"{}\": {e}", t.name))?;
            }
        }
        if self.scenes.len() > crate::clips::MAX_SLOTS {
            return Err(format!("there can be at most {} scenes", crate::clips::MAX_SLOTS));
        }
        if !lv(self.master.volume) || !pn(self.master.pan) {
            return Err("master: volume must be 0-4 and pan -1 to 1".into());
        }
        self.routing.check()?;
        Ok(())
    }

    /// The name a strip shows, by id.
    pub fn name_of(&self, id: &str) -> Option<String> {
        if id == MASTER {
            return Some("Main".into());
        }
        self.tracks
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.name.clone())
            .or_else(|| self.returns.iter().find(|r| r.id == id).map(|r| r.name.clone()))
            .or_else(|| self.groups.iter().find(|g| g.id == id).map(|g| g.name.clone()))
    }

    /// Find a strip's id by its id or its name (any case).
    pub fn resolve(&self, who: &str) -> Option<String> {
        let w = who.trim();
        if w.eq_ignore_ascii_case(MASTER) || w.eq_ignore_ascii_case("main") {
            return Some(MASTER.into());
        }
        let by_id = self.tracks.iter().map(|t| &t.id).chain(self.returns.iter().map(|r| &r.id)).chain(self.groups.iter().map(|g| &g.id)).find(|id| *id == w);
        if let Some(id) = by_id {
            return Some(id.clone());
        }
        self.tracks
            .iter()
            .map(|t| (&t.id, &t.name))
            .chain(self.returns.iter().map(|r| (&r.id, &r.name)))
            .chain(self.groups.iter().map(|g| (&g.id, &g.name)))
            .find(|(_, n)| n.eq_ignore_ascii_case(w))
            .map(|(id, _)| id.clone())
    }

    /// Change one strip's settings from a JSON object, then check the result.
    /// Keys: volume, pan, mute, solo, delay (ms), arm, monitor, to, from, input, effects,
    /// name, color, icon, midi_from and midi_channel (MIDI tracks only), group (the
    /// group strip a track or return plays through, empty for none), collapsed
    /// (groups only), and sends ({return id or name: {level, pre}}).
    pub fn set(&mut self, who: &str, ch: &serde_json::Map<String, Value>) -> Result<String, String> {
        let id = self.resolve(who).ok_or_else(|| format!("no track called \"{who}\""))?;
        let f32v = |k: &str| -> Result<Option<f32>, String> {
            match ch.get(k) {
                None => Ok(None),
                Some(v) => v.as_f64().map(|x| Some(x as f32)).ok_or_else(|| format!("{k} must be a number")),
            }
        };
        let boolv = |k: &str| -> Result<Option<bool>, String> {
            match ch.get(k) {
                None => Ok(None),
                Some(v) => v.as_bool().map(Some).ok_or_else(|| format!("{k} must be true or false")),
            }
        };
        let strv = |k: &str| -> Result<Option<String>, String> {
            match ch.get(k) {
                None => Ok(None),
                Some(v) => v.as_str().map(|s| Some(s.to_string())).ok_or_else(|| format!("{k} must be text")),
            }
        };
        let mut next = self.clone();
        let ret_ids: Vec<(String, String)> = next.returns.iter().map(|r| (r.id.clone(), r.name.clone())).collect();
        // Keys we do not know are refused, so a misspelled one fails loudly
        // instead of quietly doing nothing.
        const KNOWN: &[&str] = &[
            "volume",
            "pan",
            "mute",
            "solo",
            "arm",
            "monitor",
            "to",
            "from",
            "input",
            "effects",
            "name",
            "color",
            "icon",
            "width",
            "mic",
            "midi_from",
            "midi_channel",
            "sends",
            "delay",
            "group",
            "collapsed",
        ];
        for k in ch.keys() {
            if !KNOWN.contains(&k.as_str()) {
                return Err(format!("unknown setting \"{k}\" (known: {})", KNOWN.join(", ")));
            }
        }
        if id == MASTER {
            let m = &mut next.master;
            if let Some(v) = f32v("volume")? {
                m.volume = v;
            }
            if let Some(v) = f32v("pan")? {
                m.pan = v;
            }
            if let Some(v) = boolv("mute")? {
                m.mute = v;
            }
            if let Some(v) = boolv("arm")? {
                m.arm = v;
            }
            if let Some(v) = strv("to")? {
                m.to = v;
            }
            if let Some(v) = strv("effects")? {
                m.effects = v;
            }
        } else if let Some(t) = next.tracks.iter_mut().find(|t| t.id == id) {
            if let Some(v) = f32v("volume")? {
                t.volume = v;
            }
            if let Some(v) = f32v("pan")? {
                t.pan = v;
            }
            if let Some(v) = boolv("mute")? {
                t.mute = v;
            }
            if let Some(v) = boolv("solo")? {
                t.solo = v;
            }
            if let Some(v) = strv("group")? {
                t.group = v.trim().to_string();
            }
            if let Some(v) = f32v("delay")? {
                t.delay_ms = v.clamp(0.0, DELAY_MAX_MS);
            }
            if let Some(v) = boolv("arm")? {
                t.arm = v;
            }
            if let Some(v) = boolv("monitor")? {
                t.monitor = v;
            }
            // Whether the mic mute silences this track; the page's mic button uses it.
            if let Some(v) = boolv("mic")? {
                t.mic = Some(v);
            }
            if let Some(v) = strv("to")? {
                t.to = v;
            }
            if let Some(v) = strv("input")? {
                t.input = v;
            }
            if let Some(v) = strv("effects")? {
                t.effects = v;
            }
            if let Some(v) = strv("name")? {
                t.name = v;
            }
            if let Some(v) = strv("color")? {
                t.color = v;
            }
            if let Some(v) = strv("icon")? {
                t.icon = v;
            }
            if let Some(v) = f32v("width")? {
                t.width = v.clamp(0.0, 600.0) as u32;
            }
            if let Some(v) = strv("midi_from")? {
                t.midi_from = v.trim().to_string();
            }
            if let Some(v) = ch.get("midi_channel") {
                let n = v.as_u64().filter(|n| *n <= 16).ok_or("midi_channel must be a whole number from 0 (every channel) to 16")?;
                t.midi_channel = n as u8;
            }
            if let Some(v) = ch.get("from") {
                t.from = if v.is_null() {
                    None
                } else {
                    Some(serde_json::from_value(v.clone()).map_err(|_| "from must be {device} or {process}".to_string())?)
                };
            }
            if let Some(v) = ch.get("sends") {
                let m = v.as_object().ok_or("sends must be an object")?;
                for (k, sv) in m {
                    let rid = ret_ids
                        .iter()
                        .find(|(i, n)| i == k || n.eq_ignore_ascii_case(k))
                        .map(|(i, _)| i.clone())
                        .ok_or_else(|| format!("no return called \"{k}\""))?;
                    if sv.is_null() {
                        t.sends.remove(&rid);
                        continue;
                    }
                    let e = t.sends.entry(rid).or_insert(Send { level: 0.0, pre: false, off: false });
                    if let Some(l) = sv.get("level").and_then(Value::as_f64) {
                        e.level = l as f32;
                    }
                    if let Some(p) = sv.get("pre").and_then(Value::as_bool) {
                        e.pre = p;
                    }
                    match sv.get("off") {
                        Some(Value::Bool(b)) => e.off = *b,
                        Some(Value::String(s)) if s == "toggle" => e.off = !e.off,
                        _ => {}
                    }
                }
            }
        } else if let Some(r) = next.returns.iter_mut().find(|r| r.id == id) {
            if let Some(v) = f32v("volume")? {
                r.volume = v;
            }
            if let Some(v) = f32v("pan")? {
                r.pan = v;
            }
            if let Some(v) = boolv("mute")? {
                r.mute = v;
            }
            if let Some(v) = boolv("solo")? {
                r.solo = v;
            }
            if let Some(v) = strv("group")? {
                r.group = v.trim().to_string();
            }
            if let Some(v) = f32v("delay")? {
                r.delay_ms = v.clamp(0.0, DELAY_MAX_MS);
            }
            if let Some(v) = boolv("arm")? {
                r.arm = v;
            }
            if let Some(v) = strv("to")? {
                r.to = v;
            }
            if let Some(v) = strv("effects")? {
                r.effects = v;
            }
            if let Some(v) = strv("name")? {
                r.name = v;
            }
            if let Some(v) = strv("color")? {
                r.color = v;
            }
            if let Some(v) = strv("icon")? {
                r.icon = v;
            }
            if let Some(v) = f32v("width")? {
                r.width = v.clamp(0.0, 600.0) as u32;
            }
        } else if let Some(g) = next.groups.iter_mut().find(|g| g.id == id) {
            for k in ["sends", "from", "input", "monitor", "mic", "midi_from", "midi_channel"] {
                if ch.contains_key(k) {
                    return Err(format!("a group has no input or sends yet, so \"{k}\" does not apply (change the group's volume, pan, mute, solo, delay, arm, collapsed, to, effects, name, color, icon or width)"));
                }
            }
            if let Some(v) = f32v("volume")? {
                g.volume = v;
            }
            if let Some(v) = f32v("pan")? {
                g.pan = v;
            }
            if let Some(v) = boolv("mute")? {
                g.mute = v;
            }
            if let Some(v) = boolv("solo")? {
                g.solo = v;
            }
            if let Some(v) = f32v("delay")? {
                g.delay_ms = v.clamp(0.0, DELAY_MAX_MS);
            }
            if let Some(v) = boolv("arm")? {
                g.arm = v;
            }
            if let Some(v) = boolv("collapsed")? {
                g.collapsed = v;
            }
            if let Some(v) = strv("to")? {
                g.to = v;
            }
            if let Some(v) = strv("effects")? {
                g.effects = v;
            }
            if let Some(v) = strv("name")? {
                g.name = v;
            }
            if let Some(v) = strv("color")? {
                g.color = v;
            }
            if let Some(v) = strv("icon")? {
                g.icon = v;
            }
            if let Some(v) = f32v("width")? {
                g.width = v.clamp(0.0, 600.0) as u32;
            }
        }
        next.check()?;
        *self = next;
        Ok(id)
    }

    /// Make, change or break one wire of the patchbay grid. `to` is a return
    /// (a send, tracks only), "master", or "device:Name" (the strip's one main
    /// output, so a new one moves the old one). `level` is the linear level 0
    /// to LEVEL_MAX; None breaks the wire. A main output's level is the strip fader.
    /// A group patches like a return: its own output is its main wire, and it
    /// sends nowhere (a group isn't a destination either). A grouped track or
    /// return plays through its group, so its own output wire is refused and
    /// its sends still work. Gives back {said, replaced}, where replaced names
    /// the device it left.
    pub fn patch(&mut self, from: &str, to: &str, level: Option<f32>) -> Result<Value, String> {
        let id = self.resolve(from).filter(|i| i != MASTER).ok_or_else(|| format!("no track, return or group called \"{from}\""))?;
        if level.is_some_and(|l| !(0.0..=LEVEL_MAX).contains(&l)) {
            return Err("a level goes from off up to +12 dB".into());
        }
        let mut next = self.clone();
        let master_dev = bare(&next.master.to).to_string();
        let to = to.trim();
        let is_group = next.groups.iter().any(|g| g.id == id);
        // A grouped strip plays through its group, not its own output, so
        // patching that output would change nothing anyone hears.
        if !is_group && (to == MASTER || to.starts_with("device:")) {
            let grouped = next.tracks.iter().find(|t| t.id == id).map(|t| !t.group.is_empty()).unwrap_or(false)
                || next.returns.iter().find(|r| r.id == id).map(|r| !r.group.is_empty()).unwrap_or(false);
            if grouped {
                return Err(format!("{} plays through its group; patch the group's output instead", next.name_of(&id).unwrap_or_default()));
            }
        }
        let mut replaced = None;
        let aim_at;
        if to == MASTER || to.starts_with("device:") {
            let dev = if to == MASTER { master_dev.clone() } else { bare(to).to_string() };
            if dev.is_empty() {
                return Err("that output has no device yet".into());
            }
            if let Some(t) = next.tracks.iter_mut().find(|t| t.id == id) {
                replaced = aim(&mut t.to, &mut t.volume, &dev, &master_dev, level);
            } else if let Some(r) = next.returns.iter_mut().find(|r| r.id == id) {
                replaced = aim(&mut r.to, &mut r.volume, &dev, &master_dev, level);
            } else if let Some(g) = next.groups.iter_mut().find(|g| g.id == id) {
                replaced = aim(&mut g.to, &mut g.volume, &dev, &master_dev, level);
            }
            aim_at = dev;
        } else {
            let rid = next.returns.iter().find(|r| r.id == to || r.name.eq_ignore_ascii_case(to)).map(|r| r.id.clone());
            let rid = match rid {
                Some(rid) => rid,
                None => {
                    // A group as the destination column is refused by name, not as a typo.
                    if next.groups.iter().any(|g| g.id == to || g.name.eq_ignore_ascii_case(to)) {
                        return Err(format!("\"{to}\" is a group; a group is a strip, not a place to play into"));
                    }
                    return Err(format!("\"{to}\" isn't a return or an output"));
                }
            };
            let t = next.tracks.iter_mut().find(|t| t.id == id);
            let t = match t {
                Some(t) => t,
                None => return Err(if is_group { "a group can't send into a return".into() } else { "a return can't send into another return".into() }),
            };
            match level {
                None => {
                    t.sends.remove(&rid);
                }
                Some(l) => {
                    let e = t.sends.entry(rid.clone()).or_insert(Send { level: 0.0, pre: false, off: false });
                    e.level = l;
                }
            }
            aim_at = next.name_of(&rid).unwrap_or_default();
        }
        next.check()?;
        let said = match level {
            None => format!("{} no longer plays to {aim_at}", next.name_of(&id).unwrap_or_default()),
            Some(l) => format!("{} plays to {aim_at} at {:.1} dB", next.name_of(&id).unwrap_or_default(), if l > 0.0 { 20.0 * l.log10() } else { f32::NEG_INFINITY }),
        };
        *self = next;
        Ok(serde_json::json!({ "said": said, "replaced": replaced }))
    }

    /// Move a whole group as one block: every member track, in track order,
    /// lands together at index `to` (the first member's place in the new
    /// order, clamped to the end), the way one track moves to `to`. Members
    /// scattered through the tracks are collected into the block. Grouped
    /// returns stay in the returns list, which has its own order. The caller
    /// runs this inside one edit, so the whole move is one undo step. Gives
    /// back the group id.
    pub fn move_group(&mut self, who: &str, to: usize) -> Result<String, String> {
        let id = self.resolve(who).ok_or_else(|| format!("no track called \"{who}\""))?;
        if id == MASTER {
            return Err("the master stays where it is".into());
        }
        if !self.groups.iter().any(|g| g.id == id) {
            return Err(format!("\"{}\" is not a group", self.name_of(&id).unwrap_or_else(|| who.to_string())));
        }
        if !self.tracks.iter().any(|t| t.group == id) {
            return Err(format!("group \"{}\" has no tracks to move", self.name_of(&id).unwrap_or_default()));
        }
        let mut next = self.clone();
        let mut block: Vec<Track> = Vec::new();
        let mut rest: Vec<Track> = Vec::new();
        for t in std::mem::take(&mut next.tracks) {
            if t.group == id {
                block.push(t);
            } else {
                rest.push(t);
            }
        }
        let at = to.min(rest.len());
        for (k, m) in block.into_iter().enumerate() {
            rest.insert(at + k, m);
        }
        next.tracks = rest;
        next.check()?;
        *self = next;
        Ok(id)
    }

    /// Every device the session plays into, as written.
    pub fn outputs(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |d: &str| {
            if !d.trim().is_empty() && !out.iter().any(|o| o == d) {
                out.push(d.to_string());
            }
        };
        add(bare(&self.master.to));
        for t in &self.tracks {
            // A grouped track plays through its group, not its own output.
            if t.group.is_empty() {
                if let Some(Dest::Device(d)) = dest(&t.to) {
                    add(d);
                }
            }
        }
        for r in &self.returns {
            if r.group.is_empty() {
                if let Some(Dest::Device(d)) = dest(&r.to) {
                    add(d);
                }
            }
        }
        for g in &self.groups {
            if let Some(Dest::Device(d)) = dest(&g.to) {
                add(d);
            }
        }
        out
    }

    /// Which strips use a device, by device name as written.
    pub fn users_of(&self, device: &str) -> Vec<String> {
        let d = device.to_lowercase();
        // ASIO names share a driver prefix ("asio:X" vs "asio:X 3/4"), so only an
        // exact name counts there.
        let exact = crate::asio::is_asio(device);
        let hit = |n: &str| {
            let n = bare(n).trim().to_lowercase();
            !n.is_empty() && if exact || crate::asio::is_asio(&n) { n == d.trim() } else { d.contains(&n) || n.contains(&d) }
        };
        let mut out = Vec::new();
        if hit(&self.master.to) {
            out.push("Main".to_string());
        }
        for t in &self.tracks {
            let from = t.from.as_ref().map(|f| hit(f.name())).unwrap_or(false);
            let to = t.group.is_empty() && matches!(dest(&t.to), Some(Dest::Device(x)) if hit(x));
            if from || to {
                out.push(t.name.clone());
            }
        }
        for r in &self.returns {
            if r.group.is_empty() && matches!(dest(&r.to), Some(Dest::Device(x)) if hit(x)) {
                out.push(r.name.clone());
            }
        }
        for g in &self.groups {
            if matches!(dest(&g.to), Some(Dest::Device(x)) if hit(x)) {
                out.push(g.name.clone());
            }
        }
        out
    }

    /// A fresh id that no strip has.
    pub fn new_id(&self, base: &str) -> String {
        let taken: HashSet<&str> = self.tracks.iter().map(|t| t.id.as_str()).chain(self.returns.iter().map(|r| r.id.as_str())).chain(self.groups.iter().map(|g| g.id.as_str())).collect();
        (1..).map(|i| format!("{base}{i}")).find(|c| !taken.contains(c.as_str()) && c != MASTER).unwrap()
    }
}

/// A device name in the engine's key form: trimmed, any `device:` prefix
/// dropped, lower-cased.
fn cue_norm(dev: &str) -> String {
    let t = dev.trim().to_lowercase();
    t.strip_prefix("device:").map(|s| s.trim().to_string()).unwrap_or(t)
}

/// Whether the cue (solo-listen) device would collide with a device the
/// session already plays into. Outputs sum per device name, so a colliding
/// cue would put the private solo straight onto the air feed: the engine
/// pauses cue while this is true. `outputs()` includes the master device,
/// and the channel routing graph's output devices count too: an output the
/// graph feeds sums the cue bus onto the same device, so cueing there would
/// leak the solo into every app fed by it.
pub fn cue_blocked(s: &Session, dev: &str) -> bool {
    cue_blocked_for(s, dev, None, &[])
}

/// `cue_blocked` with the Windows default device resolved to its real
/// endpoint name (`default_name`, from `wasapi::default_device`), plus any
/// already-open endpoints' real names (`extra`). Resolving matters both
/// ways: cue on `"default"` collides with a master naming the default
/// device's real name, and cue on that real name collides with a master
/// (or routing output) that says `"default"`. Without a resolution,
/// `"default"` only matches `"default"` as written.
fn cue_blocked_for(s: &Session, dev: &str, default_name: Option<&str>, extra: &[String]) -> bool {
    let resolved = default_name.map(cue_norm).filter(|n| !n.is_empty());
    // ASIO spellings and Etcher rings canonicalise here too; the Windows
    // default is resolved only from `default_name`, so an unresolved
    // "default" still matches only itself as written.
    let canon = |d: &str| {
        let n = cue_norm(d);
        if n == "default" {
            resolved.clone().unwrap_or(n)
        } else if asio::is_asio(&n) {
            asio::canonical_output(&n).map(|c| c.to_lowercase()).unwrap_or(n)
        } else if let Some(slot) = etcher_slot(d) {
            vdev::canonical(slot).to_lowercase()
        } else {
            n
        }
    };
    let c = canon(dev);
    if c.is_empty() {
        return false;
    }
    if s.outputs().iter().any(|o| canon(o) == c) || extra.iter().any(|o| canon(o) == c) {
        return true;
    }
    let (_, outs) = crate::routing_live::Table::devices(&s.routing);
    outs.iter().any(|o| canon(o) == c)
}

/// The engine's one key for a playing device, so two spellings of the same
/// device open one output, not two: ASIO by its canonical pair name, an
/// Etcher ring by slot, and a Windows device by its resolved endpoint id
/// (so "default" and the default device's real name are one output).
fn output_key(name: &str) -> String {
    let want = bare(name).trim();
    if let Some(key) = want.strip_prefix("etcher:") {
        let key = key.trim();
        if let Ok(n) = key.parse::<u8>() {
            return vdev::canonical(vdev::Slot { kind: Kind::Input, n }).to_lowercase();
        }
        if let Some(slot) = etcher_slot(key) {
            return vdev::canonical(slot).to_lowercase();
        }
        return format!("etcher:{}", key.to_lowercase());
    }
    if asio::is_asio(want) {
        return asio::canonical_output(want).map(|c| c.to_lowercase()).unwrap_or_else(|| want.to_lowercase());
    }
    if let Some(slot) = etcher_slot(want) {
        return vdev::canonical(slot).to_lowercase();
    }
    if want.eq_ignore_ascii_case("default") {
        if let Ok((ep, _)) = wasapi::default_device(Flow::Render) {
            return format!("wasapi:{}", ep.id.to_lowercase());
        }
        return "wasapi:default".into();
    }
    if let Ok((ep, _)) = wasapi::find_device(want, Flow::Render) {
        return format!("wasapi:{}", ep.id.to_lowercase());
    }
    want.to_lowercase()
}

/// The key of the open output a written device name lands on, if any.
fn output_key_of(outputs: &HashMap<String, Output>, dev: &str) -> Option<String> {
    let lower = dev.trim().to_lowercase();
    outputs.iter().find(|(_, o)| o.matches(&lower, dev)).map(|(k, _)| k.clone())
}

fn find_output<'a>(outputs: &'a HashMap<String, Output>, lower: &str, dev: &str) -> Option<&'a Output> {
    outputs.get(lower).or_else(|| outputs.values().find(|o| o.matches(lower, dev)))
}

fn find_output_mut<'a>(outputs: &'a mut HashMap<String, Output>, lower: &str, dev: &str) -> Option<&'a mut Output> {
    if outputs.contains_key(lower) {
        return outputs.get_mut(lower);
    }
    outputs.values_mut().find(|o| o.matches(lower, dev))
}

// ------------------------------------------------------------ file and migration

pub fn path() -> PathBuf {
    match std::env::var("ETCHER_SESSION") {
        Ok(p) if !p.trim().is_empty() => PathBuf::from(p),
        _ => crate::settings::dir().join("session.json"),
    }
}

/// A session file that is there but could not be read at start. Nothing
/// writes over it until Etcher starts again.
static HELD: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Keep every save away from this file for the rest of this run.
pub fn hold(path: &Path) {
    *HELD.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.to_path_buf());
}

/// Whether this file is being kept safe from saves.
pub fn held(path: &Path) -> bool {
    HELD.lock().unwrap_or_else(|e| e.into_inner()).as_deref() == Some(path)
}

pub fn save(path: &Path, s: &Session) -> Result<(), String> {
    s.check()?;
    if held(path) {
        return Err(format!("{} couldn't be read when Etcher started, so it won't be written over. Start Etcher again once nothing else is using it.", path.display()));
    }
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let body = serde_json::to_string_pretty(s).map_err(|e| e.to_string())? + "\n";
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = std::fs::File::create(&tmp).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        f.write_all(body.as_bytes()).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        f.sync_all().map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("cannot replace {}: {e}", path.display()));
    }
    // Best effort: make the rename itself survive a power cut.
    if let Some(d) = path.parent() {
        if let Ok(dir) = std::fs::File::open(d) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

/// Read the session, or build it once from the old route file (which is
/// left as it was, so going back to an older Etcher still works).
pub fn load_or_migrate(path: &Path, routes: &str) -> Result<Session, String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => {
            // A set from a newer Etcher is refused before anything can
            // mangle and re-save it; a missing version is the oldest shape.
            if let Some(n) = serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.get("version").and_then(Value::as_u64)).filter(|n| *n > 2) {
                return Err(format!("{}: that session is version {n}, made by a newer Etcher. Update Etcher to open it.", path.display()));
            }
            let s: Session = serde_json::from_str(&raw).map_err(|e| format!("{} is not a valid session: {e}", path.display()))?;
            s.check().map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(s)
        }
        // Only a file that isn't there is made. One that is there but can't be
        // read (locked, denied) is somebody's real session.
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("couldn't read {}: {e}", path.display())),
        Err(_) => {
            let s = match router::load(routes) {
                Ok(cfg) => migrate(&cfg),
                Err(_) => Session::default(),
            };
            save(path, &s)?;
            applog::info("routing", format!("made the mixer session from the old routes: {} tracks, {} returns", s.tracks.len(), s.returns.len()));
            Ok(s)
        }
    }
}

/// Keep every part of a broken session that still makes sense. Gives back
/// the session and what had to go, or None when the text isn't a session at
/// all (not JSON, no strips in it, or made by a newer Etcher).
pub fn salvage(raw: &str) -> Option<(Session, Vec<String>)> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let o = v.as_object()?;
    if o.get("version").and_then(Value::as_u64).is_some_and(|n| n > 2) {
        return None;
    }
    let mut s = Session::default();
    let mut lost = Vec::new();
    if let Some(m) = o.get("master") {
        s.master = serde_json::from_value(m.clone()).unwrap_or_default();
        if s.check().is_err() {
            s.master = Master { to: s.master.to, effects: s.master.effects, ..Master::default() };
        }
        if serde_json::from_value::<Master>(m.clone()).ok().as_ref() != Some(&s.master) {
            lost.push("some Main settings".to_string());
        }
    }
    let list = |k: &str| o.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let called = |v: &Value, kind: &str| match v.get("name").and_then(Value::as_str) {
        Some(n) if !n.trim().is_empty() => format!("{kind} \"{n}\""),
        _ => format!("a {kind} with no name"),
    };
    for g in list("groups") {
        let Some(good) = serde_json::from_value::<Group>(g.clone()).ok() else {
            lost.push(called(&g, "group"));
            continue;
        };
        s.groups.push(good);
        if s.check().is_err() {
            s.groups.pop();
            lost.push(called(&g, "group"));
        }
    }
    for r in list("returns") {
        let Some(mut good) = serde_json::from_value::<Return>(r.clone()).ok() else {
            lost.push(called(&r, "return"));
            continue;
        };
        if !s.groups.iter().any(|g| g.id == good.group) {
            good.group.clear();
        }
        s.returns.push(good);
        if s.check().is_err() {
            s.returns.pop();
            lost.push(called(&r, "return"));
        }
    }
    for t in list("tracks") {
        let name = called(&t, "track");
        // One bad clip or send empties that slot, not the whole track.
        let mut fixed = t.clone();
        let mut bad_clips = 0;
        if let Some(clips) = fixed.get_mut("clips").and_then(Value::as_array_mut) {
            for c in clips.iter_mut().filter(|c| !c.is_null()) {
                let fine = serde_json::from_value::<crate::clips::Clip>(c.clone()).is_ok_and(|c| c.check().is_ok());
                if !fine {
                    *c = Value::Null;
                    bad_clips += 1;
                }
            }
        }
        let mut bad_sends = 0;
        if let Some(sends) = fixed.get_mut("sends").and_then(Value::as_object_mut) {
            let before = sends.len();
            sends.retain(|id, v| {
                s.returns.iter().any(|r| &r.id == id) && serde_json::from_value::<Send>(v.clone()).is_ok_and(|x| (0.0..=LEVEL_MAX).contains(&x.level))
            });
            bad_sends = before - sends.len();
        }
        let Some(mut good) = serde_json::from_value::<Track>(fixed).ok() else {
            lost.push(name);
            continue;
        };
        if !s.groups.iter().any(|g| g.id == good.group) {
            good.group.clear();
        }
        s.tracks.push(good);
        if s.check().is_err() {
            s.tracks.pop();
            lost.push(name);
            continue;
        }
        if bad_clips > 0 {
            lost.push(format!("{bad_clips} clip(s) on {name}"));
        }
        if bad_sends > 0 {
            lost.push(format!("{bad_sends} send(s) on {name}"));
        }
    }
    if s.tracks.is_empty() && s.returns.is_empty() && s.groups.is_empty() {
        return None;
    }
    if let Some(r) = o.get("routing") {
        s.routing = serde_json::from_value(r.clone()).unwrap_or_default();
        if s.check().is_err() {
            s.routing = Default::default();
        }
        if s.routing.is_empty() && serde_json::from_value::<crate::routing_graph::RoutingGraph>(r.clone()).map_or(true, |g| !g.is_empty()) {
            lost.push("the patchbay".to_string());
        }
    }
    // Scenes are rows, so a bad one becomes a blank row and the rest stay put.
    for (i, c) in list("scenes").into_iter().take(crate::clips::MAX_SLOTS).enumerate() {
        match serde_json::from_value(c) {
            Ok(c) => s.scenes.push(c),
            Err(_) => {
                s.scenes.push(Default::default());
                lost.push(format!("the name and settings of scene {}", i + 1));
            }
        }
    }
    s.check().ok()?;
    Some((s, lost))
}

fn source_label(f: &SourceSpec) -> String {
    match f {
        SourceSpec::Process { process } => procs::friendly(process),
        SourceSpec::Device { device } => router::short(device),
    }
}

/// Turn the old routes, channels and mixes into tracks, returns and a master.
pub fn migrate(cfg: &RouterCfg) -> Session {
    let mut s = Session::default();
    let lc = |x: &str| x.to_lowercase();
    let mi = cfg
        .mixes
        .iter()
        .position(|m| lc(&m.name).contains("headphone") || lc(&m.name).contains("phones"))
        .or_else(|| cfg.mixes.iter().position(|m| !m.effects.trim().is_empty()))
        .or(if cfg.mixes.is_empty() { None } else { Some(0) });
    if let Some(i) = mi {
        let m = &cfg.mixes[i];
        s.master = Master { to: m.to.clone(), effects: m.effects.clone(), volume: m.level.clamp(0.0, 2.0), pan: 0.0, mute: m.muted, arm: false };
    } else if let Some(r) = cfg.routes.iter().find(|r| r.enabled).or(cfg.routes.first()) {
        s.master.to = r.to.clone();
    }
    let master_mix = mi.map(|i| cfg.mixes[i].id.clone());
    for (i, m) in cfg.mixes.iter().enumerate() {
        if Some(i) == mi {
            continue;
        }
        s.returns.push(Return {
            id: m.id.clone(),
            name: m.name.clone(),
            width: 0,
            color: m.color.clone(),
            icon: m.icon.clone(),
            effects: m.effects.clone(),
            volume: m.level.clamp(0.0, 2.0),
            pan: 0.0,
            mute: m.muted,
            solo: false,
            group: String::new(),
            delay_ms: 0.0,
            low_delay: false,
            arm: false,
            to: format!("device:{}", m.to),
        });
    }
    for c in &cfg.channels {
        let main = master_mix.as_ref().and_then(|id| c.sends.get(id));
        let mut sends = BTreeMap::new();
        for (mid, snd) in &c.sends {
            if Some(mid) == master_mix.as_ref() {
                continue;
            }
            if s.returns.iter().any(|r| &r.id == mid) {
                sends.insert(mid.clone(), Send { level: snd.level.clamp(0.0, 2.0), pre: false, off: !snd.on });
            }
        }
        let to_main = main.map(|m| m.on && m.level > 0.0).unwrap_or(false);
        let id = if s.resolve(&c.id).is_some() || c.id == MASTER { s.new_id("t") } else { c.id.clone() };
        s.tracks.push(Track {
            id,
            name: c.name.clone(),
            width: 0,
            kind: audio(),
            midi_from: String::new(),
            midi_channel: 0,
            color: c.color.clone(),
            icon: c.icon.clone(),
            from: Some(c.from.clone()),
            input: c.input.clone(),
            mic: None,
            monitor: true,
            effects: c.effects.clone(),
            volume: (c.level * main.map(|m| m.level).unwrap_or(1.0)).clamp(0.0, 2.0),
            pan: main.map(|m| m.pan).unwrap_or(0.0).clamp(-1.0, 1.0),
            mute: c.muted,
            solo: false,
            group: String::new(),
            delay_ms: 0.0,
            low_delay: false,
            arm: false,
            to: if to_main { "master".into() } else { "none".into() },
            sends,
            clips: Vec::new(),
            arr: Vec::new(),
            auto_vol: Vec::new(),
            auto_pan: Vec::new(),
        });
    }
    for r in &cfg.routes {
        let name = if r.label.trim().is_empty() {
            format!("{} to {}", source_label(&r.from), router::short(&r.to))
        } else {
            r.label.clone()
        };
        let mut t = Track {
            id: s.new_id("t"),
            name,
            width: 0,
            kind: audio(),
            midi_from: String::new(),
            midi_channel: 0,
            color: String::new(),
            icon: if r.from.kind() == "app" { "app".into() } else { String::new() },
            from: Some(r.from.clone()),
            input: r.input.clone(),
            mic: None,
            monitor: true,
            effects: r.effects.clone(),
            volume: r.gain.clamp(0.0, 2.0),
            pan: r.pan.clamp(-1.0, 1.0),
            mute: !r.enabled,
            solo: false,
            group: String::new(),
            delay_ms: 0.0,
            low_delay: false,
            arm: false,
            to: "master".into(),
            sends: BTreeMap::new(),
            clips: Vec::new(),
            arr: Vec::new(),
            auto_vol: Vec::new(),
            auto_pan: Vec::new(),
        };
        let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
        if same(&r.to, &s.master.to) {
        } else if let Some(ret) = s.returns.iter().find(|x| same(x.to.trim_start_matches("device:"), &r.to)) {
            t.to = "none".into();
            t.volume = 1.0;
            t.sends.insert(ret.id.clone(), Send { level: r.gain.clamp(0.0, 2.0), pre: false, off: false });
        } else {
            t.to = format!("device:{}", r.to);
        }
        s.tracks.push(t);
    }
    s
}

// ------------------------------------------------------------- live status

#[derive(Serialize, Clone, Default, Debug)]
pub struct StripLive {
    pub id: String,
    /// Peak after the fader, left and right, 0 to 1 and over.
    pub peak: [f32; 2],
    /// Loudness over the last three seconds, in LUFS; -70 is silence.
    pub loud: f32,
    /// live, waiting, off or error.
    pub state: &'static str,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fx: Option<ChainLive>,
    /// Seconds recorded so far, while this strip is recording.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rec: Option<f64>,
    /// The clip playing on this track, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip: Option<crate::clips::Playing>,
    /// How much of one block's real time this strip's effects took, smoothed,
    /// 0 to 1. Zero when the strip runs no effects.
    pub perf: f32,
    /// Compensation delay holding this strip back, in ms (0 when off).
    pub comp_ms: f32,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct PortLive {
    /// The device or app, as the session names it.
    pub name: String,
    /// The real device name, once open.
    pub device: String,
    /// "in" or "out".
    pub dir: &'static str,
    pub state: &'static str,
    pub detail: String,
    pub rate: u32,
    pub channels: u16,
}

/// Things that can be heard as a crackle, counted since the mix started.
#[derive(Serialize, Clone, Default, Debug, PartialEq)]
pub struct Glitches {
    /// Times an input skipped ahead because it had run a block ahead for good.
    pub in_drops: u64,
    /// Frames skipped by those.
    pub in_drop_frames: u64,
    /// Times an input had less than a block ready and played a gap.
    pub in_gaps: u64,
    /// ASIO input blocks dropped by the driver ring (input-only drops the
    /// output underrun counter cannot see).
    pub asio_in_drops: u64,
    /// Times a strip's waiting sound was cut back to keep the delay down.
    pub out_trims: u64,
    /// Frames cut by those.
    pub out_trim_frames: u64,
    /// Driver blocks that found the output short and played silence.
    pub out_underruns: u64,
    /// Mix passes that took longer than one driver block.
    pub late_ticks: u64,
    /// The longest mix pass so far, in milliseconds.
    pub worst_tick_ms: f32,
    /// The longest one strip's effects took on one block, and which strip.
    pub worst_chain_ms: f32,
    pub worst_chain: String,
    /// Blocks where a strip's effects were too late and it played silence.
    pub chain_skips: u64,
    /// Mix passes that began more than `LATE_START_MS` after the driver block
    /// that called for them, and the longest such wait. Not heard by itself;
    /// it shows whether the PC kept the mix waiting or the mix ran long.
    pub late_starts: u64,
    pub worst_start_ms: f32,
    /// The longest whole pass, the status update included.
    pub worst_pass_ms: f32,
    /// Driver blocks that came more than half a block late, and the longest gap
    /// between two of them. Not heard by itself; it shows whether the sound
    /// card's side kept time when a silent block happened.
    pub driver_late: u64,
    pub worst_gap_ms: f32,
    /// Driver blocks the mix keeps ready ahead of the one playing. Starts at
    /// `LOCKSTEP_BLOCKS`, grows after a silent block a bigger cushion covers and
    /// steps back after a calm stretch.
    pub blocks_in_hand: u64,
}

impl Glitches {
    /// Everything that counts as a hiccup, for deciding whether to tell the owner.
    pub fn total(&self) -> u64 {
        self.in_drops + self.in_gaps + self.asio_in_drops + self.out_trims + self.out_underruns + self.late_ticks + self.chain_skips
    }

    /// A plain sentence about what happened since `before`.
    fn since(&self, before: &Glitches) -> String {
        let parts = [
            (self.in_drops - before.in_drops, "input skip"),
            (self.in_gaps - before.in_gaps, "input gap"),
            (self.asio_in_drops - before.asio_in_drops, "ASIO input drop"),
            (self.out_trims - before.out_trims, "output cut"),
            (self.out_underruns - before.out_underruns, "silent block"),
            (self.late_ticks - before.late_ticks, "late mix"),
            (self.chain_skips - before.chain_skips, "skipped effects block"),
        ];
        let said: Vec<String> = parts.iter().filter(|(n, _)| *n > 0).map(|(n, w)| format!("{n} {w}{}", if *n == 1 { "" } else { "s" })).collect();
        let mut line = format!(
            "Sound hiccups: {} (slowest mix {:.1} ms, slowest start {:.1} ms, {} late starts",
            said.join(", "),
            self.worst_tick_ms,
            self.worst_start_ms,
            self.late_starts - before.late_starts
        );
        if !self.worst_chain.is_empty() {
            line += &format!(", slowest effects {:.1} ms on {}", self.worst_chain_ms, self.worst_chain);
        }
        let late = self.driver_late.saturating_sub(before.driver_late);
        if late > 0 {
            line += &format!(", the sound card was late {late} time{} (longest gap {:.1} ms)", if late == 1 { "" } else { "s" }, self.worst_gap_ms);
        }
        line + ")"
    }

    /// Copy `o` in, keeping this one's string so the mix thread does not
    /// allocate for it.
    fn copy_from(&mut self, o: &Glitches) {
        let mut name = std::mem::take(&mut self.worst_chain);
        name.clone_from(&o.worst_chain);
        *self = Glitches { worst_chain: name, ..*o };
    }
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct Live {
    pub strips: Vec<StripLive>,
    pub ports: Vec<PortLive>,
    /// The device whose clock paces the mix.
    pub clock: String,
    pub rate: u32,
    pub recording: bool,
    /// Files written by the last or current recording.
    pub files: Vec<String>,
    /// Why the current recording is losing sound, set as soon as a take
    /// fails or falls behind; cleared when a recording starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rec_error: Option<String>,
    /// Recording blocks dropped because a take could not keep up.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub rec_dropped: u64,
    /// Delay the mix adds right now, in milliseconds: sound waiting in the
    /// clock input plus sound queued ahead of the clock device, plus any
    /// delay compensation target. On the ASIO clock only ASIO (lockstep)
    /// inputs count as the clock input; a Windows input sits at its prime
    /// forever and would mask the cushion this number proves, so its wait
    /// is published separately as `in_wait_ms`.
    pub delay_ms: f32,
    /// The longest sound waiting in any input, in milliseconds.
    pub in_wait_ms: f32,
    /// Sound queued ahead of the clock device, in milliseconds.
    pub out_ahead_ms: f32,
    /// Frames per block when the ASIO driver is the clock, else 0.
    pub block: usize,
    /// Crackle counters.
    pub glitches: Glitches,
    /// The Arrangement transport.
    pub arr: crate::arrange::ArrLive,
}

/// The `delay_ms` breakdown in milliseconds: `(delay_ms, in_wait_ms,
/// out_ahead_ms)`. `inputs` is each open input's `(on the ASIO driver,
/// queued frames)`. On an ASIO clock the delay's input term is the ASIO
/// inputs only (they play in lockstep with the output); the longest wait
/// of any input, primed Windows inputs included, is reported on its own so
/// it cannot hide cushion growth inside `delay_ms`.
fn delay_ms_parts(inputs: impl IntoIterator<Item = (bool, usize)>, asio_clock: bool, ahead_out: usize, pdc_frames: u32, rate: u32) -> (f32, f32, f32) {
    let (mut all_in, mut clock_in) = (0usize, 0usize);
    for (asio, frames) in inputs {
        all_in = all_in.max(frames);
        if asio {
            clock_in = clock_in.max(frames);
        }
    }
    if !asio_clock {
        clock_in = all_in;
    }
    let ms = |frames: usize| frames as f32 * 1000.0 / rate.max(1) as f32;
    (ms(clock_in + ahead_out) + pdc_frames as f32 * 1000.0 / rate.max(1) as f32, ms(all_in), ms(ahead_out))
}

/// A browser preview: one effect tried on a strip's sound, heard only on the
/// cue output. Never part of the session, so nothing about it is saved.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewReq {
    pub strip: String,
    pub fx: fx::EffectCfg,
}

/// What the engine thread and the app share.
pub struct Ctl {
    pub stop: AtomicBool,
    pub pending: Mutex<Option<Session>>,
    pub live: Mutex<Live>,
    pub recording: AtomicBool,
    pub rec_dir: PathBuf,
    /// Clip presses and stops waiting for the next block.
    pub clips: Mutex<Vec<crate::clips::Cmd>>,
    /// The channel routing table, handed to the mix without a lock.
    pub routing: crate::routing_live::Mailbox,
    /// The wanted cue (solo-listen) device, bare name, empty for off. The mix
    /// thread drains it beside the routing table and runs the collision guard.
    pub cue: Mutex<Option<String>>,
    /// The wanted plug-in delay compensation switch, drained beside cue.
    pub pdc: Mutex<Option<bool>>,
    /// The wanted browser preview (an inner None turns it off), drained
    /// beside cue.
    pub preview: Mutex<Option<Option<PreviewReq>>>,
}

impl Ctl {
    pub fn new(rec_dir: PathBuf) -> Self {
        Ctl {
            stop: AtomicBool::new(false),
            pending: Mutex::new(None),
            live: Mutex::new(Live::default()),
            recording: AtomicBool::new(false),
            rec_dir,
            clips: Mutex::new(Vec::new()),
            routing: crate::routing_live::Mailbox::default(),
            cue: Mutex::new(None),
            pdc: Mutex::new(None),
            preview: Mutex::new(None),
        }
    }
}

/// The session's channel routing in the form the mix plays, keyed like the
/// engine's own input and output maps. Built on the app's side.
pub fn routing_table(s: &Session) -> crate::routing_live::Table {
    crate::routing_live::Table::compile(
        &s.routing,
        |d| source_key(&SourceSpec::Device { device: d.trim().to_string() }),
        |d| output_key(d),
    )
}

pub fn recordings_dir() -> PathBuf {
    crate::settings::dir().join("Recordings")
}

// ------------------------------------------------------------- the mixer core

/// Balance with unity in the middle: turning one way fades the other side
/// out, the near side stays full.
pub fn pan_gains(p: f32) -> (f32, f32) {
    if p == 0.0 {
        return (1.0, 1.0); // the sums below land a hair under, and a centred strip must pass sound unchanged
    }
    let th = std::f32::consts::FRAC_PI_4 * (1.0 + p.clamp(-1.0, 1.0));
    let k = std::f32::consts::SQRT_2;
    ((k * th.cos()).min(1.0), (k * th.sin()).min(1.0))
}

/// Make a stereo block from a source's raw channels.
fn to_stereo(src: &[f32], ch: usize, p: Pick, out: &mut [f32]) {
    let ch = ch.max(1);
    let frames = (out.len() / 2).min(src.len() / ch);
    for f in 0..frames {
        let fr = &src[f * ch..f * ch + ch];
        let at = |i: usize| fr.get(i).copied().unwrap_or(0.0);
        let (l, r) = match p {
            Pick::All if ch == 1 => (fr[0], fr[0]),
            Pick::All => (fr[0], fr[1]),
            Pick::One(i) => (at(i), at(i)),
            Pick::Pair(i) => (at(i), at(i + 1)),
        };
        out[2 * f] = l;
        out[2 * f + 1] = r;
    }
    for x in out[frames * 2..].iter_mut() {
        *x = 0.0;
    }
}

/// Spread a stereo block onto a device's channels.
fn from_stereo(src: &[f32], ch: usize, out: &mut Vec<f32>) {
    out.clear();
    for fr in src.chunks_exact(2) {
        match ch {
            1 => out.push((fr[0] + fr[1]) * 0.5),
            _ => {
                out.push(fr[0]);
                out.push(fr[1]);
                for _ in 2..ch {
                    out.push(0.0);
                }
            }
        }
    }
}

/// Fader and pan, gliding from where they were to where they are wanted so
/// a move never clicks. Returns the peak on each side.
fn fader(src: &[f32], dst: &mut [f32], vol: &mut f32, want_vol: f32, pan: &mut f32, want_pan: f32) -> [f32; 2] {
    let frames = src.len() / 2;
    let mut peak = [0f32; 2];
    if frames == 0 {
        return peak;
    }
    let dv = (want_vol - *vol) / frames as f32;
    let dp = (want_pan - *pan) / frames as f32;
    let (mut gl, mut gr) = pan_gains(*pan);
    for f in 0..frames {
        *vol += dv;
        if dp != 0.0 {
            *pan += dp;
            (gl, gr) = pan_gains(*pan);
        }
        let l = src[2 * f] * *vol * gl;
        let r = src[2 * f + 1] * *vol * gr;
        dst[2 * f] = l;
        dst[2 * f + 1] = r;
        peak[0] = peak[0].max(l.abs());
        peak[1] = peak[1].max(r.abs());
    }
    *vol = want_vol;
    *pan = want_pan;
    peak
}

/// The fastest an automated fader moves in one frame, so a hard step in a
/// line (or the song jumping back to its loop start) is a 3 ms slope and not
/// a click. Any slope a person can draw is slower and followed exactly.
const AUTO_STEP: f32 = 1.0 / 128.0;

/// `fader` for a strip the song's automation drives: `vols` and `pans` hold a
/// value for every frame. The one without a line glides to its setting.
#[allow(clippy::too_many_arguments)]
fn fader_along(src: &[f32], dst: &mut [f32], vol: &mut f32, vols: Option<&[f32]>, want_vol: f32, pan: &mut f32, pans: Option<&[f32]>, want_pan: f32) -> [f32; 2] {
    let frames = src.len() / 2;
    let mut peak = [0f32; 2];
    if frames == 0 {
        return peak;
    }
    let toward = |cur: f32, to: f32| if (to - cur).abs() <= AUTO_STEP { to } else { cur + AUTO_STEP.copysign(to - cur) };
    let dv = (want_vol - *vol) / frames as f32;
    let dp = (want_pan - *pan) / frames as f32;
    let (mut gl, mut gr) = pan_gains(*pan);
    for f in 0..frames {
        *vol = match vols {
            Some(v) => toward(*vol, v[f]),
            None => *vol + dv,
        };
        let p = match pans {
            Some(p) => toward(*pan, p[f]),
            None => *pan + dp,
        };
        if p != *pan {
            *pan = p;
            (gl, gr) = pan_gains(p);
        }
        let l = src[2 * f] * *vol * gl;
        let r = src[2 * f + 1] * *vol * gr;
        dst[2 * f] = l;
        dst[2 * f + 1] = r;
        peak[0] = peak[0].max(l.abs());
        peak[1] = peak[1].max(r.abs());
    }
    if vols.is_none() {
        *vol = want_vol;
    }
    if pans.is_none() {
        *pan = want_pan;
    }
    peak
}

/// Add src into dst at a gliding level.
fn add_at(src: &[f32], dst: &mut [f32], cur: &mut f32, want: f32) {
    let n = src.len().min(dst.len());
    if n == 0 || (*cur == 0.0 && want == 0.0) {
        *cur = want;
        return;
    }
    let frames = n / 2;
    let d = (want - *cur) / frames.max(1) as f32;
    for f in 0..frames {
        *cur += d;
        dst[2 * f] += src[2 * f] * *cur;
        dst[2 * f + 1] += src[2 * f + 1] * *cur;
    }
    *cur = want;
}

fn add(src: &[f32], dst: &mut [f32]) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d += s;
    }
}

#[derive(Default)]
struct Glide {
    vol: f32,
    pan: f32,
    sends: HashMap<String, f32>,
    peak: [f32; 2],
    loud: etcher_fx::measure::Loudness,
    fresh: bool,
}

/// A track's source block for this tick, filled by the caller.
pub struct Block<'a> {
    pub raw: &'a [f32],
    pub ch: usize,
    /// A recording device (a mic), which the mic mute silences.
    pub mic: bool,
}

/// The browser preview as the mixer runs it.
struct Preview {
    strip: String,
    fx: fx::EffectCfg,
    /// None while a late worker still holds it (see `away`).
    chain: Option<Box<fx::Chain>>,
    away: Option<pool::Held>,
}

impl Preview {
    /// Whether the dry cue tap of strip `id` (a member of `group`, or of no
    /// group when empty) is already inside this preview's sound.
    fn covers(p: &Option<Preview>, id: &str, group: &str) -> bool {
        p.as_ref().is_some_and(|p| p.strip == id || p.strip == MASTER || (!group.is_empty() && p.strip == group))
    }

    /// Take strip `id`'s post-fader block as the preview's input.
    fn tap(p: &Option<Preview>, id: &str, post: &[f32], buf: &mut [f32]) {
        if p.as_ref().is_some_and(|p| p.strip == id) {
            buf.copy_from_slice(post);
        }
    }
}

/// Runs the session's graph on one block. Kept apart from the devices so
/// it can be tested without any.
#[derive(Default)]
pub struct Mixer {
    rate: u32,
    /// Each strip's running chain, by strip id. The chain's own name says which
    /// effects it was made for. Boxed, so a worker's pointer to one stays good
    /// while the map grows.
    chains: HashMap<String, Box<fx::Chain>>,
    glides: HashMap<String, Glide>,
    /// Each delayed strip's Track Delay line, by strip id.
    delays: HashMap<String, Delay>,
    /// Delay compensation on/off (opt-in, default off), set through the
    /// `pdc` mailbox by the mix thread. Off is today's behaviour exactly.
    pdc_on: bool,
    /// Compensation delay lines, by strip id: a second ring map so PDC
    /// never shares state with the manual Track Delay lines.
    pdc_delays: HashMap<String, Delay>,
    /// Each strip's latency in samples, refreshed every tick while
    /// compensation is on (away strips keep their cached value): the host
    /// report, or a believable impulse measurement of it.
    pdc_lat: HashMap<String, u32>,
    /// Each strip's compensation in samples for this block.
    pdc_comp: HashMap<String, u32>,
    /// Latency an impulse probe measured when a strip's chain was first
    /// built, by strip id. Absent when the chain has a plug-in (never probed)
    /// or the probe failed; `pdc_effective` decides whether it is believed.
    pdc_meas: HashMap<String, (u64, u32)>,
    /// The record-path hold for a MIDI track: its monitored sound skips the
    /// alignment hold, but its take keeps it, delayed through this line.
    pdc_rec: HashMap<String, Delay>,
    /// One track's chain block, copied for that record-path hold.
    pdc_rec_buf: Vec<f32>,
    /// The tracks' alignment target in samples (folded into delay_ms).
    pdc_target_t: u32,
    /// The longest return path: a track's own sound waits this long after its
    /// sends have left, so it lands together with what comes back.
    pdc_target_r: u32,
    pdc_dry: HashMap<String, Delay>,
    /// A grouped track's sends skip the group's delay, so they wait for it
    /// here (the taps before and after the fader).
    pdc_send_pre: HashMap<String, Delay>,
    pdc_send_post: HashMap<String, Delay>,
    pdc_send_buf: Vec<f32>,
    /// How many times the over-cap warning has fired. Latched, so a raw
    /// maximum oscillating between two over-cap values warns once.
    pdc_warnings: u64,
    /// Scratch for one refresh's per-strip latencies (groups, tracks,
    /// returns, in that order), reused every tick so an unchanged refresh
    /// allocates nothing.
    pdc_lats: Vec<u32>,
    /// Scratch path buffers for a rebuild, reused between rebuilds.
    pdc_glat: Vec<(String, u32)>,
    pdc_tpaths: Vec<(String, u32)>,
    pdc_rpaths: Vec<(String, u32)>,
    /// What the current compensation was computed from: per strip its id,
    /// effects name, group and own latency, in groups/tracks/returns
    /// order. A refresh that reads the same signature again early-outs and
    /// leaves `pdc_comp` untouched.
    pdc_sig: Vec<(String, String, String, u32, bool)>,
    pdc_sig_rate: u32,
    pdc_valid: bool,
    ret_bus: HashMap<String, Vec<f32>>,
    /// Each group strip's submix bus, by group id: grouped tracks and
    /// returns add their post-fader block here instead of their own output.
    grp_bus: HashMap<String, Vec<f32>>,
    master_bus: Vec<f32>,
    /// Sidechain taps by strip id: before effects, and after the fader.
    /// Only strips some compressor/gate listens to are captured; each map
    /// holds the most recently completed capture, so a track listening to
    /// another track gets last block's post-fader sound (chains run in
    /// parallel) while returns and master, queued later, get this block's.
    sc_pre: HashMap<String, Vec<f32>>,
    sc_post: HashMap<String, Vec<f32>>,
    /// Strip ids referenced as a sidechain source, and the bank version
    /// they were collected at.
    sc_wanted: std::sync::Arc<HashSet<String>>,
    sc_bank: u64,
    /// The private solo-listen output's bare device name; empty is off. Set
    /// through `set_cue` by the mix thread after its collision guard.
    cue_dev: String,
    cue_bus: Vec<f32>,
    preview: Option<Preview>,
    preview_buf: Vec<f32>,
    post: Vec<f32>,
    /// The song's volume and pan lines over this block, one value a frame.
    auto_vol: Vec<f32>,
    auto_pan: Vec<f32>,
    /// The clips playing on each track.
    player: crate::clips::Player,
    /// Each track's block from its input to its fader, in track order, so
    /// every track's effects can run at once.
    kept: Vec<Kept>,
    /// Worker threads for the effects; 0 runs them all on the mix thread.
    workers: usize,
    pool: Option<pool::Pool>,
    jobs: Vec<pool::Job>,
    fates: Vec<pool::Fate>,
    /// Two jobs share a chain or buffer (only with repeated strip ids), so
    /// this batch runs in order here.
    one_by_one: bool,
    /// Strips whose chain is still stuck on a worker.
    away: Vec<Away>,
    /// How long a batch may take; None is two blocks, at least 10 ms.
    budget: Option<Duration>,
    /// The slowest chain block so far and whose it was.
    worst_ms: f32,
    worst_id: String,
    /// Chain blocks skipped because they were too late.
    skips: u64,
    /// MIDI messages that came in since the last block, from every port.
    midi_in: Vec<crate::miditrack::Raw>,
    /// When the last block was mixed, in `miditrack::now_micros`.
    midi_at: u64,
    /// One MIDI track's events for the block being mixed.
    midi_ev: Vec<crate::miditrack::Timed>,
    /// The ports the MIDI tracks listen to, as last handed to `miditrack`.
    midi_ports: std::collections::BTreeSet<String>,
    /// Each strip's share of one block's real time its effects took, smoothed,
    /// with the tick the reading came from. Counts blocks in `perf_tick`.
    perf: HashMap<String, (f32, u64)>,
    perf_tick: u64,
    /// One block's real-time length in milliseconds, set at the top of `tick`.
    block_ms: f32,
}

/// A Track Delay line: a stereo ring as long as the longest delay.
#[derive(Default)]
struct Delay {
    ring: Vec<f32>,
    w: usize,
    /// The lag being played, in frames.
    lag: usize,
    /// The lag a running fade started from, frames of fade left, and the
    /// fade's whole length (so the blend is the same however a fade is
    /// split across blocks). No fade when `fade` is 0.
    from: usize,
    fade: usize,
    fade_len: usize,
}

impl Delay {
    /// Hold `buf` (interleaved stereo) back by `ms`. A strip at 0 drops its
    /// line, so turning the delay back up starts from silence, not old sound.
    fn run(lines: &mut HashMap<String, Delay>, id: &str, ms: f32, rate: u32, buf: &mut [f32]) {
        if ms <= 0.0 {
            if !lines.is_empty() {
                lines.remove(id);
            }
            return;
        }
        let frames = (DELAY_MAX_MS / 1000.0 * rate as f32) as usize + 1;
        let lag = ((ms / 1000.0 * rate as f32).round() as usize).min(frames - 1);
        Self::run_samples(lines, id, lag, frames, buf);
    }

    /// Hold `buf` back by `lag` frames in a ring of `frames`. A lag of 0
    /// drops the line, so re-enabling never replays stale sound. A lag
    /// change steps the read head at once; `run_samples_smooth` is the
    /// fading version.
    fn run_samples(lines: &mut HashMap<String, Delay>, id: &str, lag: usize, frames: usize, buf: &mut [f32]) {
        if lag == 0 || frames < 2 {
            if !lines.is_empty() {
                lines.remove(id);
            }
            return;
        }
        if !lines.contains_key(id) {
            lines.insert(id.to_string(), Delay { ring: vec![0.0; frames * 2], w: 0, ..Default::default() });
        }
        let d = lines.get_mut(id).unwrap();
        if d.ring.len() != frames * 2 {
            d.ring = vec![0.0; frames * 2];
            d.w = 0;
        }
        let lag = lag.min(frames - 1);
        d.lag = lag;
        d.from = lag;
        d.fade = 0;
        d.fade_len = 0;
        for f in buf.chunks_exact_mut(2) {
            let w = d.w;
            d.ring[w * 2] = f[0];
            d.ring[w * 2 + 1] = f[1];
            let r = (w + frames - d.lag) % frames;
            f[0] = d.ring[r * 2];
            f[1] = d.ring[r * 2 + 1];
            d.w = (w + 1) % frames;
        }
    }

    /// Like `run_samples`, but a lag change fades from the old read head to
    /// the new one over `ramp` frames instead of jumping, so a moving
    /// compensation target never clicks. A target of 0 fades out and then
    /// drops the line. The fade carries over between blocks; the output is
    /// the same every run for the same input.
    fn run_samples_smooth(lines: &mut HashMap<String, Delay>, id: &str, lag: usize, frames: usize, buf: &mut [f32], ramp: usize) {
        if frames < 2 {
            lines.remove(id);
            return;
        }
        let lag = lag.min(frames - 1);
        if !lines.contains_key(id) {
            if lag == 0 {
                return;
            }
            lines.insert(id.to_string(), Delay { ring: vec![0.0; frames * 2], w: 0, lag, from: lag, fade: 0, fade_len: 0 });
        } else {
            let d = lines.get_mut(id).unwrap();
            if d.ring.len() != frames * 2 {
                d.ring = vec![0.0; frames * 2];
                d.w = 0;
                d.lag = lag;
                d.from = lag;
                d.fade = 0;
                d.fade_len = 0;
            }
        }
        {
            let d = lines.get_mut(id).unwrap();
            for f in buf.chunks_exact_mut(2) {
                // Finish the current blend before starting another one.
                // Restarting early would jump to the unfinished read head.
                if d.fade == 0 && lag != d.lag {
                    d.from = d.lag;
                    d.lag = lag;
                    d.fade_len = ramp.max(1);
                    d.fade = d.fade_len;
                }
                let w = d.w;
                d.ring[w * 2] = f[0];
                d.ring[w * 2 + 1] = f[1];
                let rn = (w + frames - d.lag) % frames;
                if d.fade > 0 {
                    let ro = (w + frames - d.from) % frames;
                    let k = 1.0 - d.fade as f32 / d.fade_len as f32;
                    f[0] = d.ring[ro * 2] + (d.ring[rn * 2] - d.ring[ro * 2]) * k;
                    f[1] = d.ring[ro * 2 + 1] + (d.ring[rn * 2 + 1] - d.ring[ro * 2 + 1]) * k;
                    d.fade -= 1;
                } else {
                    f[0] = d.ring[rn * 2];
                    f[1] = d.ring[rn * 2 + 1];
                }
                d.w = (w + 1) % frames;
            }
        }
        if lag == 0 && lines.get(id).is_some_and(|d| d.lag == 0 && d.fade == 0) {
            lines.remove(id);
        }
    }
}

/// The most compensation (ms) delay compensation will hold a strip back.
const PDC_MAX_MS: f32 = 200.0;

/// How long a changed compensation fades from the old read head to the new
/// one, in frames (about 2.7 ms at 48 kHz).
const PDC_RAMP_FRAMES: usize = 128;

/// How far a probed latency may differ from the host report and still be
/// believed. An impulse that comes out much later is a wet echo or a tail,
/// not latency; one much earlier means a dry path the report cannot see.
const PDC_PROBE_TOL: u32 = 2;

/// The latency to use for a strip: the host's report, unless an impulse probe
/// measured something close to it (within `PDC_PROBE_TOL`) and within `cap`.
/// A wild measurement is discarded, so a failed probe can never produce an
/// absurd delay.
fn pdc_effective(reported: u32, measured: Option<u32>, cap: u32) -> u32 {
    match measured {
        Some(m) if m <= cap && m.abs_diff(reported) <= PDC_PROBE_TOL => m,
        _ => reported,
    }
}

/// Compensation targets from per-strip path latencies: the target is the
/// largest path, clamped to `cap`; every strip gets target - path.
fn pdc_targets(paths: &[(String, u32)], cap: u32) -> (u32, Vec<(String, u32)>) {
    let raw = paths.iter().map(|(_, p)| *p).max().unwrap_or(0);
    let target = raw.min(cap);
    (target, paths.iter().map(|(id, p)| (id.clone(), target.saturating_sub(*p))).collect())
}

#[derive(Default)]
struct Kept {
    buf: Vec<f32>,
    mic: bool,
    clip_on: bool,
    /// MIDI messages this track has not played yet (past the last block end).
    midi_pending: Vec<crate::miditrack::Raw>,
}

/// A strip whose chain a worker is still stuck in. It plays silence until the
/// chain comes back.
struct Away {
    id: String,
    name: String,
    held: pool::Held,
}

#[derive(Clone, Copy)]
enum Stage {
    Tracks,
    Returns,
    Groups,
    Master,
}

/// The MIDI ports a session's MIDI tracks listen to (an empty name is every
/// port).
pub fn midi_ports_of(s: &Session) -> std::collections::BTreeSet<String> {
    s.tracks.iter().filter(|t| t.is_midi()).map(|t| t.midi_from.trim().to_string()).collect()
}

/// What a MIDI track's strip says: whether it has an instrument to play and
/// whether its port is there.
pub fn midi_status(t: &Track, has_instrument: bool, open: &[String], deck: &str) -> (&'static str, String) {
    if !has_instrument {
        return ("waiting", "No instrument: the first plugin in this track's effects plays the notes".into());
    }
    let from = t.midi_from.trim();
    if from.is_empty() {
        return ("live", "Listening on every MIDI port".into());
    }
    if open.iter().any(|p| crate::miditrack::port_matches(from, p)) || (!deck.trim().is_empty() && crate::miditrack::port_matches(from, deck)) {
        ("live", format!("Listening on {from}"))
    } else {
        ("waiting", format!("Waiting for the MIDI port {from}"))
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        // The session stopped: let the MIDI ports go.
        if !self.midi_ports.is_empty() {
            crate::miditrack::want(Default::default());
        }
    }
}

impl Mixer {
    /// Take what came in on the MIDI ports since the last call. A MIDI track's
    /// next block plays it.
    pub fn midi_pull(&mut self) {
        if self.midi_ports.is_empty() {
            return;
        }
        crate::miditrack::drain(&mut self.midi_in);
        // Nothing is mixing (no device), so keep only the newest.
        if self.midi_in.len() > 4096 {
            self.midi_in.drain(..2048);
        }
    }

    /// Whether a track's effects chain has a plugin to play.
    pub fn midi_has_instrument(&mut self, bank: &Bank, id: &str, effects: &str) -> bool {
        match Self::chain(&mut self.chains, self.rate, id, effects) {
            Some(c) => c.has_instrument(bank),
            None => false,
        }
    }

    /// Fire, release or stop clips.
    pub fn clip(&mut self, cmd: crate::clips::Cmd) {
        self.player.apply(cmd, self.rate);
    }

    /// The Arrangement transport, for the page.
    pub fn arr_live(&self) -> crate::arrange::ArrLive {
        self.player.arr.live()
    }

    /// What a track's clip is doing, for the page.
    pub fn playing(&self, track: &str) -> Option<crate::clips::Playing> {
        self.player.playing(track, self.rate)
    }

    pub fn new(rate: u32) -> Self {
        let mut m = Self::default();
        m.rate = rate;
        m
    }

    /// Start every chain fresh at a new rate.
    pub fn set_rate(&mut self, rate: u32) {
        if rate != self.rate {
            self.rate = rate;
            self.chains.clear();
            self.sc_pre.clear();
            self.sc_post.clear();
            self.pdc_delays.clear();
            self.pdc_lat.clear();
            self.pdc_comp.clear();
            self.pdc_meas.clear();
            self.pdc_rec.clear();
            self.pdc_rec_buf.clear();
            self.pdc_clear_taps();
            self.pdc_warnings = 0;
            self.pdc_lats.clear();
            self.pdc_glat.clear();
            self.pdc_tpaths.clear();
            self.pdc_rpaths.clear();
            self.pdc_sig.clear();
            self.pdc_sig_rate = 0;
            self.pdc_valid = false;
            for a in &mut self.away {
                a.name.clear(); // made for the old rate: drop it when it comes back
            }
            if let Some(p) = self.preview.take() {
                self.set_preview(Some(PreviewReq { strip: p.strip, fx: p.fx }));
            }
        }
    }

    /// Point the private solo-listen (cue) tap at `dev`, a bare device name,
    /// or switch it off with an empty name. Assigns only on change, so calling
    /// it every block is free.
    pub fn set_cue(&mut self, dev: &str) {
        let d = bare(dev).trim().to_string();
        if d != self.cue_dev {
            self.cue_dev = d;
        }
    }

    /// Try one effect on a strip's sound, heard only on the cue output, or
    /// stop with None. It never touches a strip's own chain or the main mix.
    pub fn set_preview(&mut self, req: Option<PreviewReq>) {
        self.preview = req.map(|r| {
            let mut chain = Box::new(fx::Chain::new(fx::PREVIEW, self.rate, 2));
            chain.build_direct(std::slice::from_ref(&r.fx));
            Preview { strip: r.strip, fx: r.fx, chain: Some(chain), away: None }
        });
    }

    /// Run the preview on the block `tick` tapped for it and add the result to
    /// the cue bus. It goes last and gets one block at most, and a late or
    /// stuck effect only silences the preview.
    fn run_preview(&mut self, n: usize, bypass: bool) {
        let Some(mut p) = self.preview.take() else { return };
        if let Some((chain, _)) = p.away.as_mut().and_then(|h| h.back()) {
            p.away = None;
            p.chain = Some(chain);
        }
        if let Some(chain) = p.chain.as_mut() {
            if !chain.built() {
                chain.build_direct(std::slice::from_ref(&p.fx));
            }
            if self.pool.is_none() && self.workers > 0 && pool::enabled() {
                self.pool = Some(pool::Pool::new(self.workers));
            }
            let budget = self.budget.unwrap_or_else(|| Duration::from_secs_f64(n as f64 / self.rate.max(1) as f64));
            self.jobs.clear();
            self.jobs.push(pool::Job { chain: &mut **chain as *mut fx::Chain, buf: self.preview_buf.as_mut_ptr(), len: self.preview_buf.len(), bypass, tag: 0, cost: chain.cost });
            match &mut self.pool {
                Some(pool) => pool.run(&self.jobs, &mut self.fates, budget),
                None => pool::inline(&self.jobs, &mut self.fates, budget),
            }
            self.jobs.clear();
            match self.fates[0] {
                pool::Fate::Done(ms) => {
                    chain.cost = if chain.cost == 0.0 { ms } else { chain.cost * 0.9 + ms * 0.1 };
                    add(&self.preview_buf, &mut self.cue_bus);
                }
                pool::Fate::Skipped => {}
                pool::Fate::Stuck(t) => {
                    if let (Some(pool), Some(chain)) = (&self.pool, p.chain.take()) {
                        // The worker keeps writing the old buffer until it lets go.
                        let old = std::mem::take(&mut self.preview_buf);
                        p.away = Some(pool.hold(t, chain, old));
                    }
                }
            }
        }
        self.preview = Some(p);
    }

    /// Switch plug-in delay compensation on or off. Off drops every comp
    /// line at once, so re-enabling never replays stale sound (see the
    /// refresh in `tick`, which also clears them while off).
    pub fn set_pdc(&mut self, on: bool) {
        self.pdc_on = on;
        if !on {
            self.pdc_delays.clear();
            self.pdc_comp.clear();
            self.pdc_rec.clear();
            self.pdc_rec_buf.clear();
            self.pdc_clear_taps();
            self.pdc_warnings = 0;
            self.pdc_sig.clear();
            self.pdc_valid = false;
        }
    }

    fn pdc_clear_taps(&mut self) {
        self.pdc_target_t = 0;
        self.pdc_target_r = 0;
        self.pdc_dry.clear();
        self.pdc_send_pre.clear();
        self.pdc_send_post.clear();
    }

    /// This strip's compensation in ms, for the status readout (0 when off).
    /// On a MIDI track it is the hold the take gets, not the (smaller) hold
    /// on what the player hears.
    pub fn comp_ms(&self, id: &str) -> f32 {
        if !self.pdc_on {
            return 0.0;
        }
        self.pdc_comp.get(id).copied().unwrap_or(0) as f32 * 1000.0 / self.rate.max(1) as f32
    }

    /// Read one strip's chain latency, syncing its chain first like `queue`
    /// does. An away (stuck) strip keeps its cached latency and its chain
    /// is not read while a worker holds it; a strip with no chain reports
    /// 0. A chain built on this call is impulse-probed once (if it has no
    /// plug-in) and a believable measurement stands in for the host report
    /// (see `pdc_effective`). The cached value is updated in place: an
    /// unchanged read inserts no owned key and allocates nothing.
    fn pdc_read_lat(&mut self, bank: &Bank, id: &str, effects: &str, cap: u32) -> u32 {
        let name = effects.trim();
        if !name.is_empty() && self.away.iter().any(|a| a.id == id && a.name == name) {
            return self.pdc_lat.get(id).copied().unwrap_or(0);
        }
        // Built just now means it has never played, so probing it is safe.
        let fresh = !name.is_empty() && !self.chains.get(id).is_some_and(|c| c.name == name);
        let version = bank.version();
        let lat = match Self::chain(&mut self.chains, self.rate, id, name) {
            Some(c) => {
                c.sync(bank);
                let lat = c.latency_samples();
                if fresh {
                    self.pdc_meas.remove(id);
                    if !c.has_plugins() {
                        let frames = cap as usize + 1;
                        if let Some(m) = c.probe_latency(frames, cap) {
                            self.pdc_meas.insert(id.to_string(), (version, m));
                        }
                        c.rearm_after_probe(bank);
                    }
                }
                let measured = self.pdc_meas.get(id).filter(|(v, _)| *v == version).map(|(_, m)| *m);
                pdc_effective(lat, measured, cap)
            }
            None => {
                self.pdc_meas.remove(id);
                0
            },
        };
        match self.pdc_lat.get_mut(id) {
            Some(v) => {
                *v = lat;
                lat
            }
            None => {
                self.pdc_lat.insert(id.to_string(), lat);
                lat
            }
        }
    }

    /// Recompute compensation targets at a stage boundary: tracks align to
    /// the largest track path (a grouped member's path includes its group's
    /// latency), returns align to the largest return path, and the tracks'
    /// own sound waits for the returns (`pdc_target_r`). Master and groups
    /// get none, and a strip set to low delay is left out of all of it.
    /// Off or bypassed is today's behaviour with empty comp maps.
    ///
    /// Event-driven: every tick re-reads each chain's latency (a cheap
    /// sync version check plus a live atomic read, no allocation) into
    /// the reused `pdc_lats` scratch and compares it, with the strips'
    /// ids, effects names and groups, against `pdc_sig`. Only a mismatch
    /// — a session, settings or latency change — rebuilds the path
    /// buffers, targets and comp map, updating `pdc_comp` in place.
    /// An unchanged refresh leaves every map exactly as it was.
    fn pdc_refresh(&mut self, s: &Session, bank: &Bank, bypass: bool) {
        if !self.pdc_on || bypass {
            self.pdc_delays.clear();
            self.pdc_comp.clear();
            self.pdc_rec.clear();
            self.pdc_clear_taps();
            self.pdc_valid = false;
            self.pdc_sig.clear();
            self.pdc_lats.clear();
            self.pdc_glat.clear();
            self.pdc_tpaths.clear();
            self.pdc_rpaths.clear();
            return;
        }
        let cap = (PDC_MAX_MS / 1000.0 * self.rate as f32).round() as u32;
        // Read every strip's latency into the reused scratch, groups
        // first so their latencies head the buffer.
        self.pdc_lats.clear();
        for g in &s.groups {
            let l = self.pdc_read_lat(bank, &g.id, &g.effects, cap);
            self.pdc_lats.push(l);
        }
        for t in &s.tracks {
            let l = self.pdc_read_lat(bank, &t.id, &t.effects, cap);
            self.pdc_lats.push(l);
        }
        for r in &s.returns {
            let l = self.pdc_read_lat(bank, &r.id, &r.effects, cap);
            self.pdc_lats.push(l);
        }
        // Unchanged since the last rebuild? Then the targets and comp map
        // still hold, and touching them would only churn allocations.
        if self.pdc_valid && self.pdc_sig_rate == self.rate && self.pdc_sig.len() == self.pdc_lats.len() {
            let sig_at = |i: usize, id: &str, effects: &str, group: &str, lat: u32, low: bool| {
                self.pdc_sig.get(i).is_some_and(|(a, b, c, l, w)| a == id && b == effects.trim() && c == group && *l == lat && *w == low)
            };
            let mut same = true;
            let mut i = 0;
            for g in &s.groups {
                same = same && sig_at(i, &g.id, &g.effects, "", self.pdc_lats[i], false);
                i += 1;
            }
            for t in &s.tracks {
                same = same && sig_at(i, &t.id, &t.effects, &t.group, self.pdc_lats[i], t.low_delay);
                i += 1;
            }
            for r in &s.returns {
                same = same && sig_at(i, &r.id, &r.effects, &r.group, self.pdc_lats[i], r.low_delay);
                i += 1;
            }
            if same {
                return;
            }
        }
        // Something changed: remember the new signature, then rebuild.
        self.pdc_sig.clear();
        {
            let mut i = 0;
            for g in &s.groups {
                self.pdc_sig.push((g.id.clone(), g.effects.trim().to_string(), String::new(), self.pdc_lats[i], false));
                i += 1;
            }
            for t in &s.tracks {
                self.pdc_sig.push((t.id.clone(), t.effects.trim().to_string(), t.group.clone(), self.pdc_lats[i], t.low_delay));
                i += 1;
            }
            for r in &s.returns {
                self.pdc_sig.push((r.id.clone(), r.effects.trim().to_string(), r.group.clone(), self.pdc_lats[i], r.low_delay));
                i += 1;
            }
        }
        self.pdc_sig_rate = self.rate;
        self.pdc_valid = true;
        let path_of = |lat: u32, group: &str, glat: &[(String, u32)]| -> u32 {
            let g = if group.is_empty() { 0 } else { glat.iter().find(|(id, _)| id == group).map(|(_, l)| *l).unwrap_or(0) };
            lat.saturating_add(g)
        };
        self.pdc_glat.clear();
        for (i, g) in s.groups.iter().enumerate() {
            self.pdc_glat.push((g.id.clone(), self.pdc_lats[i]));
        }
        self.pdc_tpaths.clear();
        for (j, t) in s.tracks.iter().enumerate() {
            if t.low_delay {
                continue;
            }
            let p = path_of(self.pdc_lats[s.groups.len() + j], &t.group, &self.pdc_glat);
            self.pdc_tpaths.push((t.id.clone(), p));
        }
        self.pdc_rpaths.clear();
        for (j, r) in s.returns.iter().enumerate() {
            if r.low_delay {
                continue;
            }
            let p = path_of(self.pdc_lats[s.groups.len() + s.tracks.len() + j], &r.group, &self.pdc_glat);
            self.pdc_rpaths.push((r.id.clone(), p));
        }
        let raw_t = self.pdc_tpaths.iter().map(|(_, p)| *p).max().unwrap_or(0);
        if raw_t > cap && self.pdc_warnings == 0 {
            self.pdc_warnings += 1;
            applog::warn("routing", format!("delay compensation capped at {PDC_MAX_MS:.0} ms (a chain reports {:.1} ms)", raw_t as f32 * 1000.0 / self.rate.max(1) as f32));
        }
        let (tt, tcomps) = pdc_targets(&self.pdc_tpaths, cap);
        let (tr, rcomps) = pdc_targets(&self.pdc_rpaths, cap);
        self.pdc_target_t = tt;
        self.pdc_target_r = tr;
        // Update the comp map in place: drop gone strips, set the rest
        // without re-inserting owned keys that are already there.
        self.pdc_comp.retain(|k, _| tcomps.iter().any(|(id, _)| id == k) || rcomps.iter().any(|(id, _)| id == k));
        for (id, comp) in tcomps.into_iter().chain(rcomps) {
            match self.pdc_comp.get_mut(&id) {
                Some(v) => *v = comp,
                None => {
                    self.pdc_comp.insert(id, comp);
                }
            }
        }
    }

    /// Run the effects on `n` worker threads; 0 runs them on the mix thread.
    /// The workers start on the first tick that needs them.
    pub fn set_workers(&mut self, n: usize) {
        if n != self.workers {
            self.workers = n;
            self.pool = None;
        }
    }

    /// The slowest chain so far and the blocks skipped, into the counters.
    pub fn note_glitches(&self, g: &mut Glitches) {
        if self.worst_ms > g.worst_chain_ms {
            g.worst_chain_ms = self.worst_ms;
            g.worst_chain.clone_from(&self.worst_id);
        }
        g.chain_skips = self.skips;
    }

    /// Forget chains and glides of strips that are gone.
    pub fn prune(&mut self, s: &Session) {
        let mut keep: HashMap<&str, &str> = HashMap::new();
        let mut ids: HashSet<String> = HashSet::new();
        ids.insert(MASTER.into());
        keep.insert(MASTER, s.master.effects.trim());
        for t in &s.tracks {
            keep.insert(&t.id, t.effects.trim());
            ids.insert(t.id.clone());
        }
        for r in &s.returns {
            keep.insert(&r.id, r.effects.trim());
            ids.insert(r.id.clone());
        }
        for g in &s.groups {
            keep.insert(&g.id, g.effects.trim());
            ids.insert(g.id.clone());
        }
        if self.preview.as_ref().is_some_and(|p| !ids.contains(&p.strip)) {
            self.preview = None;
        }
        self.chains.retain(|k, c| keep.get(k.as_str()).is_some_and(|name| *name == c.name));
        self.glides.retain(|k, _| ids.contains(k));
        self.ret_bus.retain(|k, _| ids.contains(k));
        self.grp_bus.retain(|k, _| ids.contains(k));
        self.sc_pre.retain(|k, _| ids.contains(k));
        self.sc_post.retain(|k, _| ids.contains(k));
        self.delays.retain(|k, _| ids.contains(k));
        self.pdc_delays.retain(|k, _| ids.contains(k));
        self.pdc_lat.retain(|k, _| ids.contains(k));
        self.pdc_comp.retain(|k, _| ids.contains(k));
        self.pdc_meas.retain(|k, _| ids.contains(k));
        self.pdc_rec.retain(|k, _| ids.contains(k));
        self.pdc_dry.retain(|k, _| ids.contains(k));
        self.pdc_send_pre.retain(|k, _| ids.contains(k));
        self.pdc_send_post.retain(|k, _| ids.contains(k));
        // A deleted strip's send glides into a return would otherwise live
        // in every surviving glide forever; drop sends to dead returns.
        let ret_ids: HashSet<&str> = s.returns.iter().map(|r| r.id.as_str()).collect();
        for g in self.glides.values_mut() {
            g.sends.retain(|k, _| ret_ids.contains(k.as_str()));
        }
        self.kept.truncate(s.tracks.len());
        self.player.prune(&|k| ids.contains(k));
        let ports = midi_ports_of(s);
        if ports != self.midi_ports {
            crate::miditrack::want(ports.clone());
            if ports.is_empty() {
                self.midi_in.clear();
            }
            self.midi_ports = ports;
        }
    }

    /// The strip's chain, made on first use or when its effects name changes.
    /// Looking it up costs no allocation.
    fn chain<'a>(chains: &'a mut HashMap<String, Box<fx::Chain>>, rate: u32, id: &str, name: &str) -> Option<&'a mut fx::Chain> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        if !chains.get(id).is_some_and(|c| c.name == name) {
            chains.insert(id.to_string(), Box::new(fx::Chain::new(name, rate, 2)));
        }
        chains.get_mut(id).map(|c| &mut **c)
    }

    /// Line up a strip's chain for this block. It is looked up and synced
    /// (which may load a plugin) here; only the sound work goes to a worker.
    fn queue(&mut self, bank: &Bank, id: &str, effects: &str, stage: Stage, tag: usize, bypass: bool) {
        let buf = match stage {
            Stage::Tracks => &mut self.kept[tag].buf,
            Stage::Returns => match self.ret_bus.get_mut(id) {
                Some(b) => b,
                None => return,
            },
            Stage::Groups => match self.grp_bus.get_mut(id) {
                Some(b) => b,
                None => return,
            },
            Stage::Master => &mut self.master_bus,
        };
        let name = effects.trim();
        if !name.is_empty() && self.away.iter().any(|a| a.id == id && a.name == name) {
            self.skips += 1;
            buf.fill(0.0);
            return;
        }
        let Some(c) = Self::chain(&mut self.chains, self.rate, id, name) else { return };
        c.sync(bank);
        // Hand each sidechain effect its source's tap as it stands now (a
        // gone source arms empty, so the effect listens to itself). Done
        // here, on the mix thread before dispatch, like `feed_midi`.
        c.arm_sidechains(&self.sc_pre, &self.sc_post);
        let cost = c.cost;
        let (chain, ptr) = (c as *mut fx::Chain, buf.as_mut_ptr());
        if self.jobs.iter().any(|j| j.chain == chain || j.buf == ptr) {
            self.one_by_one = true;
        }
        self.jobs.push(pool::Job { chain, buf: ptr, len: buf.len(), bypass, tag, cost });
    }

    /// Run the lined-up chains, heaviest first, then settle each one: note its
    /// time, silence a block that never started, and take a strip whose chain
    /// is stuck out of play until its worker lets go.
    fn run_jobs(&mut self, s: &Session, stage: Stage, n: usize) {
        if self.jobs.is_empty() {
            return;
        }
        if self.pool.is_none() && self.workers > 0 && pool::enabled() {
            self.pool = Some(pool::Pool::new(self.workers));
        }
        let one_by_one = std::mem::take(&mut self.one_by_one);
        let budget = self.budget.unwrap_or_else(|| Duration::from_secs_f64((2.0 * n as f64 / self.rate.max(1) as f64).max(0.010)));
        match &mut self.pool {
            Some(p) if !one_by_one => {
                self.jobs.sort_unstable_by(|a, b| b.cost.total_cmp(&a.cost));
                p.run(&self.jobs, &mut self.fates, budget);
            }
            _ => pool::inline(&self.jobs, &mut self.fates, budget),
        }
        for k in 0..self.jobs.len() {
            let (job, fate) = (self.jobs[k], self.fates[k]);
            let (id, effects) = match stage {
                Stage::Tracks => (s.tracks[job.tag].id.as_str(), s.tracks[job.tag].effects.trim()),
                Stage::Returns => (s.returns[job.tag].id.as_str(), s.returns[job.tag].effects.trim()),
                Stage::Groups => (s.groups[job.tag].id.as_str(), s.groups[job.tag].effects.trim()),
                Stage::Master => (MASTER, s.master.effects.trim()),
            };
            match fate {
                pool::Fate::Done(ms) => {
                    // SAFETY: done means the worker has let go of the chain.
                    let c = unsafe { &mut *job.chain };
                    c.cost = if c.cost == 0.0 { ms } else { c.cost * 0.9 + ms * 0.1 };
                    self.note_chain(id, ms);
                }
                pool::Fate::Skipped => {
                    self.skips += 1;
                    // SAFETY: a job that never started leaves its buffer to us.
                    unsafe { std::slice::from_raw_parts_mut(job.buf, job.len) }.fill(0.0);
                }
                pool::Fate::Stuck(t) => {
                    self.skips += 1;
                    let Some(p) = &self.pool else { continue };
                    let Some((key, chain)) = self.chains.remove_entry(id) else { continue };
                    let buf = match stage {
                        Stage::Tracks => &mut self.kept[job.tag].buf,
                        Stage::Returns => self.ret_bus.get_mut(id).expect("queued from ret_bus"),
                        Stage::Groups => self.grp_bus.get_mut(id).expect("queued from grp_bus"),
                        Stage::Master => &mut self.master_bus,
                    };
                    // The worker keeps writing the old buffer; this block plays a silent one.
                    let old = std::mem::replace(buf, vec![0.0; job.len]);
                    applog::try_warn("routing", format!("Effects on {id} took over {:.0} ms, so that strip is silent until they finish.", budget.as_secs_f32() * 1000.0));
                    self.away.push(Away { id: key, name: effects.to_string(), held: p.hold(t, chain, old) });
                }
            }
        }
    }

    /// Take back chains whose stuck block has finished, if their strip still
    /// wants them.
    fn reclaim(&mut self, s: &Session) -> Vec<String> {
        let mut done = Vec::new();
        let mut i = 0;
        while i < self.away.len() {
            let Some((chain, ms)) = self.away[i].held.back() else {
                i += 1;
                continue;
            };
            let a = self.away.swap_remove(i);
            done.push(a.id.clone());
            self.note_chain(&a.id, ms);
            applog::try_warn("routing", format!("Effects on {} answered again after {:.0} ms.", a.id, ms));
            let effects = if a.id == MASTER {
                Some(s.master.effects.trim())
            } else {
                s.tracks.iter().find(|t| t.id == a.id).map(|t| t.effects.trim()).or_else(|| s.returns.iter().find(|r| r.id == a.id).map(|r| r.effects.trim())).or_else(|| s.groups.iter().find(|g| g.id == a.id).map(|g| g.effects.trim()))
            };
            if !a.name.is_empty() && effects == Some(a.name.as_str()) && !self.chains.contains_key(&a.id) {
                self.chains.insert(a.id, chain);
            }
        }
        done
    }

    fn note_chain(&mut self, id: &str, ms: f32) {
        if ms > self.worst_ms {
            self.worst_ms = ms;
            self.worst_id.clear();
            self.worst_id.push_str(id);
        }
        // The strip's share of one block's real time. Smoothed toward the new
        // reading only within the same block, so a strip seen once does not
        // remember an older block's share. Clamped: a block that overran still
        // reads as the whole budget, never more.
        let share = if self.block_ms > 0.0 { (ms / self.block_ms).clamp(0.0, 1.0) } else { 0.0 };
        match self.perf.get_mut(id) {
            Some(e) if e.1 == self.perf_tick => e.0 += (share - e.0) * 0.3,
            Some(e) => *e = (share, self.perf_tick),
            None => {
                // The one place a strip joins the map; from here on it updates
                // in place, so the mix thread allocates nothing per block.
                self.perf.insert(id.to_string(), (share, self.perf_tick));
            }
        }
    }

    /// Halve the share of every strip whose chain sat this block out, and drop
    /// strips whose share has faded away. Cheap: the map holds one entry per
    /// strip at most, and nothing is allocated.
    fn perf_decay(&mut self) {
        self.perf.retain(|_, e| {
            if e.1 < self.perf_tick {
                e.0 *= 0.5;
            }
            e.0 > 0.0005 || e.1 == self.perf_tick
        });
    }

    /// A strip's smoothed share of one block's real time, 0 to 1.
    pub fn perf_of(&self, id: &str) -> f32 {
        self.perf.get(id).map_or(0.0, |e| e.0)
    }

    /// Refresh the referenced-source set when the bank changed, dropping
    /// taps nobody listens to any more.
    fn sc_refresh(&mut self, bank: &Bank) {
        let v = bank.version();
        if v == self.sc_bank {
            return;
        }
        // An edit being saved right now: keep the old set and retry next block.
        let Some(w) = bank.sc_sources() else { return };
        self.sc_bank = v;
        self.sc_wanted = w;
        let stale: Vec<String> = self.sc_pre.keys().filter(|k| !self.sc_wanted.contains(*k)).cloned().collect();
        for k in stale {
            self.sc_pre.remove(&k);
        }
        let stale: Vec<String> = self.sc_post.keys().filter(|k| !self.sc_wanted.contains(*k)).cloned().collect();
        for k in stale {
            self.sc_post.remove(&k);
        }
    }

    /// Capture `buf` as strip `id`'s tap, but only when something listens
    /// to it. The stored buffer is resized and reused, like the buses.
    fn sc_tap(wanted: &HashSet<String>, map: &mut HashMap<String, Vec<f32>>, id: &str, buf: &[f32]) {
        if !wanted.contains(id) {
            return;
        }
        let e = map.entry(id.to_string()).or_default();
        e.clear();
        e.resize(buf.len(), 0.0);
        e.copy_from_slice(buf);
    }

    fn glide<'a>(glides: &'a mut HashMap<String, Glide>, id: &str, vol: f32, pan: f32) -> &'a mut Glide {
        if !glides.contains_key(id) {
            glides.insert(id.to_string(), Glide::default());
        }
        let g = glides.get_mut(id).unwrap();
        if !g.fresh {
            // A new strip starts where it is set, not from silence.
            g.fresh = true;
            g.vol = vol;
            g.pan = pan;
        }
        g
    }

    /// Mix one block of `n` frames. `source` gives each track its block (or
    /// None when it has nothing); `out` takes each device's stereo share;
    /// `rec` takes the recorded strips' blocks (after effects, before the
    /// fader, as Ableton records).
    pub fn tick<'s>(
        &mut self,
        s: &Session,
        n: usize,
        bank: &Bank,
        source: &mut dyn FnMut(&Track) -> Option<Block<'s>>,
        out: &mut dyn FnMut(&str, &[f32]),
        rec: &mut dyn FnMut(&str, &[f32]),
    ) {
        let len = n * 2;
        let mic_muted = bank.muted.load(Ordering::Relaxed);
        let bypass = bank.bypass.load(Ordering::Relaxed);
        // One block's real-time length, what the effects' shares are measured
        // against. Set before the chains run, used by `note_chain`.
        self.perf_tick += 1;
        self.block_ms = n as f32 * 1000.0 / self.rate.max(1) as f32;
        let reclaimed = self.reclaim(s);
        // An instrument that sat out a stuck block missed its note-offs:
        // rescue it before this block's carried notes replay.
        for id in &reclaimed {
            if let Some(t) = s.tracks.iter().find(|t| &t.id == id && t.is_midi()) {
                if let Some(c) = Self::chain(&mut self.chains, self.rate, id, &t.effects) {
                    c.feed_midi(bank, &crate::miditrack::all_notes_off_events());
                }
            }
        }
        self.sc_refresh(bank);
        self.pdc_refresh(s, bank, bypass);
        self.master_bus.clear();
        self.master_bus.resize(len, 0.0);
        self.cue_bus.clear();
        self.cue_bus.resize(len, 0.0);
        self.preview_buf.clear();
        self.preview_buf.resize(len, 0.0);
        for r in &s.returns {
            if !self.ret_bus.contains_key(&r.id) {
                self.ret_bus.insert(r.id.clone(), Vec::new());
            }
            let b = self.ret_bus.get_mut(&r.id).unwrap();
            b.clear();
            b.resize(len, 0.0);
        }
        for g in &s.groups {
            if !self.grp_bus.contains_key(&g.id) {
                self.grp_bus.insert(g.id.clone(), Vec::new());
            }
            let b = self.grp_bus.get_mut(&g.id).unwrap();
            b.clear();
            b.resize(len, 0.0);
        }
        self.post.resize(len, 0.0);
        if self.kept.len() < s.tracks.len() {
            self.kept.resize_with(s.tracks.len(), Kept::default);
        }
        let solo_t = s.tracks.iter().any(|t| t.solo);
        let solo_r = s.returns.iter().any(|r| r.solo);
        let solo_g: Vec<&str> = s.groups.iter().filter(|g| g.solo).map(|g| g.id.as_str()).collect();
        let any_gsolo = !solo_g.is_empty();
        // With a cue device set, solo leaves the main mix and sends alone and
        // plays only to the cue output. The collision guard runs in the mix
        // thread, which clears the cue device (see `run_until`) when the cue
        // output is already used by the session, so here cue is simply on
        // whenever a device is set.
        let cue_active = !self.cue_dev.is_empty();
        let rate = self.rate;
        // The MIDI that came in since the last block, for the MIDI tracks.
        let midi_now = crate::miditrack::now_micros();
        let midi_msgs = std::mem::take(&mut self.midi_in);

        self.player.arr.begin(n, rate, crate::fx::tempo_bpm());
        for (t, k) in s.tracks.iter().zip(self.kept.iter_mut()) {
            k.buf.resize(len, 0.0);
            k.mic = false;
            k.clip_on = false;
            if t.is_midi() {
                // A MIDI track's input is silence; its instrument (the first
                // plugin of its effects) makes the sound from the notes. The
                // notes are handed over here, one track at a time, and the
                // instrument plays them when its chain runs below.
                k.buf.fill(0.0);
                let name = t.effects.trim();
                let mut batch = std::mem::take(&mut k.midi_pending);
                batch.extend(midi_msgs.iter().cloned());
                if self.away.iter().any(|a| a.id == t.id && a.name == name) {
                    k.midi_pending = batch;
                } else {
                    let used = crate::miditrack::events_for_counted(&t.midi_from, t.midi_channel, &batch, self.midi_at, midi_now, n, rate, &mut self.midi_ev);
                    if let Some(c) = Self::chain(&mut self.chains, rate, &t.id, &t.effects) {
                        c.feed_midi(bank, &self.midi_ev);
                    }
                    k.midi_pending = batch[used..].to_vec();
                }
                continue;
            }
            match source(t) {
                Some(b) => {
                    k.mic = b.mic;
                    to_stereo(b.raw, b.ch, pick(&t.input).unwrap_or(Pick::All), &mut k.buf);
                }
                None => k.buf.fill(0.0),
            }
            // A clip plays into the track before its effects, as in Live. While
            // one plays, a track whose input is off or muted carries only the
            // clip.
            let sess = self.player.active(&t.id);
            let arr = !sess && self.player.arr.sounding(&t.id);
            k.clip_on = sess || arr;
            if k.clip_on {
                if !t.monitor || (k.mic && mic_muted) {
                    k.buf.fill(0.0);
                }
                if sess {
                    self.player.mix(&t.id, &mut k.buf, rate);
                } else {
                    self.player.arr.mix(&t.id, &mut k.buf, rate);
                }
            }
        }
        // The pre-effects sidechain tap: each track as filled above (a MIDI
        // track's is silence; its sound is made inside its chain).
        for (t, k) in s.tracks.iter().zip(self.kept.iter_mut()) {
            Self::sc_tap(&self.sc_wanted, &mut self.sc_pre, &t.id, &k.buf);
        }
        // Every track's effects at once, then the rest of each track in order.
        self.jobs.clear();
        for (i, t) in s.tracks.iter().enumerate() {
            self.queue(bank, &t.id, &t.effects, Stage::Tracks, i, bypass);
        }
        self.run_jobs(s, Stage::Tracks, n);

        for (t, k) in s.tracks.iter().zip(self.kept.iter_mut()) {
            if k.mic && mic_muted && !k.clip_on {
                k.buf.fill(0.0);
            }
            let mut rec_held = false;
            if self.pdc_on {
                let c = self.pdc_comp.get(&t.id).copied().unwrap_or(0) as usize;
                let frames = (PDC_MAX_MS / 1000.0 * rate as f32) as usize + 1;
                if t.is_midi() {
                    // An instrument is played, not just mixed: what the player
                    // hears skips the alignment hold, so keys answer at the
                    // instrument's own latency. The take keeps the hold on a
                    // copy, so recordings still line up with every other take.
                    if t.arm && (c > 0 || self.pdc_rec.contains_key(&t.id)) {
                        self.pdc_rec_buf.resize(len, 0.0);
                        self.pdc_rec_buf.copy_from_slice(&k.buf);
                        Delay::run_samples_smooth(&mut self.pdc_rec, &t.id, c, frames, &mut self.pdc_rec_buf, PDC_RAMP_FRAMES);
                        rec_held = true;
                    } else {
                        self.pdc_rec.remove(&t.id);
                    }
                    Delay::run_samples_smooth(&mut self.pdc_delays, &t.id, 0, frames, &mut k.buf, PDC_RAMP_FRAMES);
                } else {
                    self.pdc_rec.remove(&t.id);
                    Delay::run_samples_smooth(&mut self.pdc_delays, &t.id, c, frames, &mut k.buf, PDC_RAMP_FRAMES);
                }
            }
            if t.arm {
                if rec_held {
                    rec(&t.id, &self.pdc_rec_buf);
                } else {
                    rec(&t.id, &k.buf);
                }
            }
            Delay::run(&mut self.delays, &t.id, t.delay_ms, rate, &mut k.buf);
            let in_solo_grp = !t.group.is_empty() && solo_g.contains(&t.group.as_str());
            let on = (t.monitor || k.clip_on) && !t.mute && !(solo_t && !t.solo && !in_solo_grp && !cue_active) && !(any_gsolo && !in_solo_grp);
            // Arrangement automation rides the fader while the song plays.
            // With compensation on, the sound at this fader left the song some
            // samples ago: its line is read at that same moment.
            let late = if self.pdc_valid { self.pdc_lat.get(&t.id).copied().unwrap_or(0) + if t.is_midi() { 0 } else { self.pdc_comp.get(&t.id).copied().unwrap_or(0) } } else { 0 };
            let (av, ap) = self.player.arr.auto(&t.id, k.buf.len() / 2, late, &mut self.auto_vol, &mut self.auto_pan);
            let (vol, pan) = (if on { t.volume } else { 0.0 }, t.pan);
            // Off is off, whatever the song's line says.
            let vols = (av && on).then_some(&self.auto_vol[..]);
            let pans = ap.then_some(&self.auto_pan[..]);
            let first = |line: Option<&[f32]>, own: f32| line.and_then(|l| l.first().copied()).unwrap_or(own);
            let g = Self::glide(&mut self.glides, &t.id, first(vols, vol), first(pans, pan));
            let pk = if vols.is_some() || pans.is_some() {
                fader_along(&k.buf, &mut self.post, &mut g.vol, vols, vol, &mut g.pan, pans, pan)
            } else {
                fader(&k.buf, &mut self.post, &mut g.vol, vol, &mut g.pan, pan)
            };
            Self::sc_tap(&self.sc_wanted, &mut self.sc_post, &t.id, &self.post);
            g.peak = [g.peak[0].max(pk[0]), g.peak[1].max(pk[1])];
            g.loud.push(self.rate, &self.post);
            Preview::tap(&self.preview, &t.id, &self.post, &mut self.preview_buf);
            // The cue tap takes the same post-fader block the main path gets,
            // so the private listen hears the track as the stream does. A
            // strip being previewed is heard through the preview instead.
            if cue_active && (t.solo || in_solo_grp) && (t.monitor || k.clip_on) && !t.mute && !Preview::covers(&self.preview, &t.id, &t.group) {
                add(&self.post, &mut self.cue_bus);
            }
            // What the sends read. A member of a slow group gives its sends the
            // group's delay too, since they leave before the group's effects.
            let hold = self.pdc_on && !t.low_delay && !t.is_midi();
            let pdc_ring = (PDC_MAX_MS / 1000.0 * rate as f32) as usize + 1;
            let glat = if hold && !t.group.is_empty() && !t.sends.is_empty() { self.pdc_glat.iter().find(|(id, _)| *id == t.group).map_or(0, |(_, l)| *l as usize) } else { 0 };
            let late_sends = glat > 0 || self.pdc_send_post.contains_key(&t.id) || self.pdc_send_pre.contains_key(&t.id);
            if late_sends {
                // Before-fader sound in the first half, after-fader in the second.
                self.pdc_send_buf.clear();
                self.pdc_send_buf.extend_from_slice(&k.buf);
                self.pdc_send_buf.extend_from_slice(&self.post);
                let (pre, post) = self.pdc_send_buf.split_at_mut(k.buf.len());
                Delay::run_samples_smooth(&mut self.pdc_send_pre, &t.id, glat, pdc_ring, pre, PDC_RAMP_FRAMES);
                Delay::run_samples_smooth(&mut self.pdc_send_post, &t.id, glat, pdc_ring, post, PDC_RAMP_FRAMES);
            }
            for (rid, snd) in &t.sends {
                let Some(bus) = self.ret_bus.get_mut(rid) else { continue };
                let want = if on && !snd.off { snd.level } else { 0.0 };
                if !g.sends.contains_key(rid) {
                    g.sends.insert(rid.clone(), want);
                }
                let cur = g.sends.get_mut(rid).unwrap();
                let src = match (late_sends, snd.pre) {
                    (false, true) => &k.buf[..],
                    (false, false) => &self.post[..],
                    (true, true) => &self.pdc_send_buf[..k.buf.len()],
                    (true, false) => &self.pdc_send_buf[k.buf.len()..],
                };
                add_at(src, bus, cur, want);
            }
            if self.pdc_on {
                let wait = if hold { self.pdc_target_r as usize } else { 0 };
                Delay::run_samples_smooth(&mut self.pdc_dry, &t.id, wait, pdc_ring, &mut self.post, PDC_RAMP_FRAMES);
            }
            if !t.group.is_empty() {
                // Through its group strip instead of its own output; sends
                // above already tapped this track as usual.
                if let Some(bus) = self.grp_bus.get_mut(&t.group) {
                    add(&self.post, bus);
                }
            } else {
                match dest(&t.to) {
                    Some(Dest::Master) => add(&self.post, &mut self.master_bus),
                    Some(Dest::Device(d)) => out(d, &self.post),
                    _ => {}
                }
            }
        }

        self.player.arr.end(n);

        // Those messages are played; keep the buffer for the next block.
        // Advance the block anchor by one block (re-anchoring after a stall)
        // instead of jumping to the wall clock, so offsets stay honest.
        self.midi_in = midi_msgs;
        self.midi_in.clear();
        if self.midi_at == 0 {
            self.midi_at = midi_now;
        }
        let next = crate::miditrack::block_end(self.midi_at, n, rate);
        self.midi_at = if next >= midi_now { next } else { midi_now };

        // The returns' pre-effects taps: what the sends delivered, before
        // their chains run.
        for r in &s.returns {
            if let Some(bus) = self.ret_bus.get(&r.id) {
                Self::sc_tap(&self.sc_wanted, &mut self.sc_pre, &r.id, bus);
            }
        }
        self.jobs.clear();
        for (i, r) in s.returns.iter().enumerate() {
            self.queue(bank, &r.id, &r.effects, Stage::Returns, i, bypass);
        }
        self.run_jobs(s, Stage::Returns, n);
        for r in &s.returns {
            // Borrow the bus out and put it back, so its key is never rebuilt.
            let Some(mut bus) = self.ret_bus.get_mut(&r.id).map(std::mem::take) else { continue };
            if self.pdc_on {
                let c = self.pdc_comp.get(&r.id).copied().unwrap_or(0) as usize;
                let frames = (PDC_MAX_MS / 1000.0 * self.rate as f32) as usize + 1;
                Delay::run_samples_smooth(&mut self.pdc_delays, &r.id, c, frames, &mut bus, PDC_RAMP_FRAMES);
            }
            if r.arm {
                rec(&r.id, &bus);
            }
            Delay::run(&mut self.delays, &r.id, r.delay_ms, self.rate, &mut bus);
            let in_solo_grp = !r.group.is_empty() && solo_g.contains(&r.group.as_str());
            let on = !r.mute && !(solo_r && !r.solo && !in_solo_grp && !cue_active) && !(any_gsolo && !in_solo_grp);
            let g = Self::glide(&mut self.glides, &r.id, if on { r.volume } else { 0.0 }, r.pan);
            let pk = fader(&bus, &mut self.post, &mut g.vol, if on { r.volume } else { 0.0 }, &mut g.pan, r.pan);
            Self::sc_tap(&self.sc_wanted, &mut self.sc_post, &r.id, &self.post);
            g.peak = [g.peak[0].max(pk[0]), g.peak[1].max(pk[1])];
            g.loud.push(self.rate, &self.post);
            Preview::tap(&self.preview, &r.id, &self.post, &mut self.preview_buf);
            if cue_active && (r.solo || in_solo_grp) && !r.mute && !Preview::covers(&self.preview, &r.id, &r.group) {
                add(&self.post, &mut self.cue_bus);
            }
            if !r.group.is_empty() {
                if let Some(gbus) = self.grp_bus.get_mut(&r.group) {
                    add(&self.post, gbus);
                }
            } else {
                match dest(&r.to) {
                    Some(Dest::Master) => add(&self.post, &mut self.master_bus),
                    Some(Dest::Device(d)) => out(d, &self.post),
                    _ => {}
                }
            }
            if let Some(slot) = self.ret_bus.get_mut(&r.id) {
                *slot = bus;
            }
        }

        // The group strips: each member bus gets the group's own chain,
        // delay and fader, then plays to the group's output. No sidechain
        // taps are taken for a group in v1; a grouped track's own taps stay
        // its own post-fader block, taken above.
        self.jobs.clear();
        for (i, g) in s.groups.iter().enumerate() {
            self.queue(bank, &g.id, &g.effects, Stage::Groups, i, bypass);
        }
        self.run_jobs(s, Stage::Groups, n);
        for g in &s.groups {
            let Some(mut bus) = self.grp_bus.get_mut(&g.id).map(std::mem::take) else { continue };
            if g.arm {
                rec(&g.id, &bus);
            }
            Delay::run(&mut self.delays, &g.id, g.delay_ms, self.rate, &mut bus);
            let on = !g.mute;
            let gl = Self::glide(&mut self.glides, &g.id, if on { g.volume } else { 0.0 }, g.pan);
            let pk = fader(&bus, &mut self.post, &mut gl.vol, if on { g.volume } else { 0.0 }, &mut gl.pan, g.pan);
            gl.peak = [gl.peak[0].max(pk[0]), gl.peak[1].max(pk[1])];
            gl.loud.push(self.rate, &self.post);
            Preview::tap(&self.preview, &g.id, &self.post, &mut self.preview_buf);
            match dest(&g.to) {
                Some(Dest::Master) => add(&self.post, &mut self.master_bus),
                Some(Dest::Device(d)) => out(d, &self.post),
                _ => {}
            }
            if let Some(slot) = self.grp_bus.get_mut(&g.id) {
                *slot = bus;
            }
        }

        let m = &s.master;
        // Master's pre-effects tap: everything mixed so far, before its chain.
        Self::sc_tap(&self.sc_wanted, &mut self.sc_pre, MASTER, &self.master_bus);
        self.jobs.clear();
        self.queue(bank, MASTER, &m.effects, Stage::Master, 0, bypass);
        self.run_jobs(s, Stage::Master, n);
        let bus = std::mem::take(&mut self.master_bus);
        if m.arm {
            rec(MASTER, &bus);
        }
        let want = if m.mute { 0.0 } else { m.volume };
        let g = Self::glide(&mut self.glides, MASTER, want, m.pan);
        let pk = fader(&bus, &mut self.post, &mut g.vol, want, &mut g.pan, m.pan);
        Self::sc_tap(&self.sc_wanted, &mut self.sc_post, MASTER, &self.post);
        Preview::tap(&self.preview, MASTER, &self.post, &mut self.preview_buf);
        g.peak = [g.peak[0].max(pk[0]), g.peak[1].max(pk[1])];
        g.loud.push(self.rate, &self.post);
        if !bare(&m.to).is_empty() {
            out(bare(&m.to), &self.post);
        }
        self.master_bus = bus;
        if cue_active {
            self.run_preview(n, bypass);
            let cue_bus = std::mem::take(&mut self.cue_bus);
            out(&self.cue_dev, &cue_bus);
            self.cue_bus = cue_bus;
        }
        // Strips whose chain sat this block out fall toward silence, and gone
        // strips leave the map.
        self.perf_decay();
    }

    /// Peaks since the last call, then let them fall.
    fn take_peak(&mut self, id: &str) -> [f32; 2] {
        match self.glides.get_mut(id) {
            Some(g) => {
                let p = [g.peak[0].min(LEVEL_MAX), g.peak[1].min(LEVEL_MAX)];
                g.peak = [g.peak[0] * 0.7, g.peak[1] * 0.7];
                p
            }
            None => [0.0, 0.0],
        }
    }

    fn loud(&self, id: &str) -> f32 {
        self.glides.get(id).map_or(etcher_fx::measure::QUIET, |g| g.loud.lufs())
    }

    /// A strip's chain meters into `out`; false (and `out` untouched) when it has none.
    fn take_fx_into(&mut self, id: &str, effects: &str, out: &mut ChainLive) -> bool {
        let name = effects.trim();
        match self.chains.get_mut(id) {
            Some(c) if !name.is_empty() && c.name == name => {
                c.take_live_into(out);
                true
            }
            _ => false,
        }
    }

    fn chain_missing(&self, id: &str, effects: &str) -> bool {
        let name = effects.trim();
        !name.is_empty() && self.chains.get(id).is_some_and(|c| c.name == name && !c.found())
    }
}

// ------------------------------------------------------------- devices

const RETRY: Duration = Duration::from_secs(3);
/// How soon to ask the probe helper again after its first look was not in yet.
const PROBE_WAIT: Duration = Duration::from_millis(250);
/// Blocks kept in hand when the ASIO driver is the clock, to begin with: one
/// playing, one ready.
const LOCKSTEP_BLOCKS: usize = 2;
/// The most it grows to after silent blocks (about 21 ms at 256 frames, 48 kHz).
const MOST_IN_HAND: usize = 4;
/// How long the mix must stay a whole block clear of silence before a grown
/// cushion steps back one block. Doubles each time a step back was followed by
/// a silent block, up to `CALM_MOST`.
const CALM_FIRST: Duration = Duration::from_secs(120);
const CALM_MOST: Duration = Duration::from_secs(30 * 60);
/// The most often the log mentions new crackle.
const GLITCH_TELL: Duration = Duration::from_secs(10);
/// A mix pass that begins this long after its driver block counts as a late start.
const LATE_START_MS: f32 = 2.0;

fn source_key(f: &SourceSpec) -> String {
    let mut k = String::new();
    source_key_into(f, &mut k);
    k
}

/// `source_key` written into a buffer the caller keeps, so the mix thread
/// never allocates one per block.
fn source_key_into(f: &SourceSpec, out: &mut String) {
    out.clear();
    out.push_str(f.kind());
    out.push(':');
    push_lower(f.name().trim(), out);
}

/// Add `s` in lower case to `out`; plain names take no allocation.
fn push_lower(s: &str, out: &mut String) {
    if s.is_ascii() {
        out.extend(s.chars().map(|c| c.to_ascii_lowercase()));
    } else {
        out.push_str(&s.to_lowercase());
    }
}

/// A strip's effect meters into the status, reusing what it already holds.
fn strip_fx(mixer: &mut Mixer, id: &str, effects: &str, fx: &mut Option<ChainLive>) {
    if !mixer.take_fx_into(id, effects, fx.get_or_insert_with(ChainLive::default)) {
        *fx = None;
    }
}

/// A strip's compensation into its (possibly reused) status slot. Every
/// strip kind goes through here, master included, so a slot whose strip
/// was deleted never keeps showing the dead strip's held-back line on
/// whichever strip now sits in it.
fn put_comp(st: &mut StripLive, mixer: &Mixer, id: &str) {
    st.comp_ms = mixer.comp_ms(id);
}

/// Copy `src` into `dst`, keeping `dst`'s memory.
fn put(dst: &mut String, src: &str) {
    if dst != src {
        dst.clear();
        dst.push_str(src);
    }
}

/// The part of a device name in brackets, which names the hardware or cable.
fn suffix(name: &str) -> &str {
    match (name.rfind('('), name.rfind(')')) {
        (Some(a), Some(b)) if b > a => &name[a + 1..b],
        _ => "",
    }
}

/// Marks a return's own recording device in the list of open outputs.
const RECORDING: &str = "recording:";

/// Would listening to `endpoint` hear what Etcher plays into `outputs`?
fn loops_back(endpoint: &str, loopback: bool, outputs: &[String]) -> bool {
    if endpoint.is_empty() {
        return false;
    }
    if loopback {
        return outputs.iter().any(|o| o.eq_ignore_ascii_case(endpoint));
    }
    // A return's own recording device. A track's playback device may have the
    // very same name without being its other end, hence the mark.
    if outputs.iter().filter_map(|o| o.strip_prefix(RECORDING)).any(|o| o.eq_ignore_ascii_case(endpoint)) {
        return true;
    }
    // Etcher writes an input's ring straight, and names that output after the
    // input itself, so the same name on both ends is the loop.
    if suffix(endpoint).eq_ignore_ascii_case(crate::vdev::DEVICE) && outputs.iter().any(|o| o.eq_ignore_ascii_case(endpoint)) {
        return true;
    }
    // Pool names: what goes into "Etcher Feed N" (older setups) comes out of
    // "Etcher Virtual Input N".
    if let Some(i) = etcher_slot(endpoint).filter(|s| s.kind == crate::vdev::Kind::Input) {
        if outputs.iter().filter_map(|o| etcher_slot(o)).any(|o| o.kind != crate::vdev::Kind::Output && o.n == i.n) {
            return true;
        }
    }
    // Another maker's virtual cable (if one is installed) plays whatever goes
    // into its other end. Nothing here needs one to exist.
    let sx = suffix(endpoint);
    !sx.is_empty() && is_cable(sx) && outputs.iter().any(|o| suffix(o) == sx)
}

/// The Etcher slot a device name stands for, with or without the
/// "(Etcher Virtual Audio)" part Windows adds.
fn etcher_slot(name: &str) -> Option<crate::vdev::Slot> {
    let n = bare(name);
    let n = match n.rfind(" (") {
        Some(a) if n.ends_with(')') => &n[..a],
        _ => n,
    };
    crate::vdev::parse_slot(n)
}

/// A bracket suffix that names a two-ended virtual cable.
fn is_cable(sx: &str) -> bool {
    let l = sx.to_ascii_lowercase();
    l.contains("virtual cable") || l.contains("vb-audio")
}

/// Where a track's sound comes in: a Windows device or app, the ASIO driver, or the track's own device.
enum Cap {
    Wasapi(Capture),
    Asio(asio::InPort),
    Own(own::Listen),
}

impl Cap {
    fn channels(&self) -> u16 {
        match self {
            Cap::Wasapi(c) => c.channels,
            Cap::Asio(p) => p.channels,
            Cap::Own(_) => own::CHANNELS,
        }
    }

    fn rate(&self) -> u32 {
        match self {
            Cap::Wasapi(c) => c.rate,
            Cap::Asio(p) => p.rate,
            Cap::Own(_) => own::RATE,
        }
    }

    fn drain(&self, out: &mut Vec<f32>) -> Result<usize, String> {
        match self {
            Cap::Wasapi(c) => c.drain(out).map_err(|e| e.to_string()),
            Cap::Asio(p) => p.drain(out),
            // read when its sound is needed, see `Input::deal_own`
            Cap::Own(_) => Ok(0),
        }
    }

    fn stop(&self) {
        if let Cap::Wasapi(c) = self {
            let _ = c.stop();
        }
    }

    fn is_asio(&self) -> bool {
        matches!(self, Cap::Asio(_))
    }
}

/// Where a strip plays out: a Windows device, or a pair on the ASIO driver.
enum Ren {
    Wasapi(Render),
    Asio(asio::OutPort),
    /// Straight into an Etcher Virtual Input's ring, no playing device.
    Ring(crate::ringfeed::RingFeed),
    /// The return's own recording device.
    Own(own::Feed),
    #[cfg(test)]
    Test(bench::TestPort),
}

impl Ren {
    /// The rate the ASIO driver runs at right now; None for anything else.
    fn driver_rate(&self) -> Option<u32> {
        match self {
            Ren::Asio(p) => Some(p.driver_rate()),
            _ => None,
        }
    }

    fn channels(&self) -> u16 {
        match self {
            Ren::Wasapi(r) => r.channels,
            Ren::Asio(p) => p.channels,
            Ren::Ring(_) => crate::ringfeed::CHANNELS,
            Ren::Own(_) => own::CHANNELS,
            #[cfg(test)]
            Ren::Test(_) => 2,
        }
    }

    fn rate(&self) -> u32 {
        match self {
            Ren::Wasapi(r) => r.rate,
            Ren::Asio(p) => p.rate,
            Ren::Ring(_) => crate::ringfeed::RATE,
            Ren::Own(_) => own::RATE,
            #[cfg(test)]
            Ren::Test(_) => 48_000,
        }
    }

    fn queued(&self) -> Result<u32, String> {
        match self {
            Ren::Wasapi(r) => r.queued().map_err(|e| e.to_string()),
            Ren::Asio(p) => p.queued(),
            Ren::Ring(f) => f.queued(),
            Ren::Own(_) => Err("The device host keeps this one's pace".into()),
            #[cfg(test)]
            Ren::Test(p) => p.queued(),
        }
    }

    /// Why the device did not give Etcher what it asked for (exclusive mode).
    fn note(&self) -> Option<&str> {
        match self {
            Ren::Wasapi(r) => r.note.as_deref(),
            _ => None,
        }
    }

    fn exclusive(&self) -> bool {
        matches!(self, Ren::Wasapi(r) if r.exclusive)
    }

    fn write(&self, data: &[f32]) -> Result<usize, String> {
        match self {
            Ren::Wasapi(r) => r.write(data).map_err(|e| e.to_string()),
            Ren::Asio(p) => p.write(data),
            Ren::Ring(f) => f.write(data),
            Ren::Own(f) => Ok(f.write(data)),
            #[cfg(test)]
            Ren::Test(p) => p.write(data),
        }
    }

    fn stop(&self) {
        match self {
            Ren::Wasapi(r) => {
                let _ = r.stop();
            }
            Ren::Ring(f) => f.stop(),
            Ren::Own(f) => f.stop(),
            Ren::Asio(_) => {}
            #[cfg(test)]
            Ren::Test(_) => {}
        }
    }

    fn ring(&self) -> Option<&crate::ringfeed::RingFeed> {
        match self {
            Ren::Ring(f) => Some(f),
            _ => None,
        }
    }

    fn event_output(&self) -> Option<&Render> {
        match self {
            Ren::Wasapi(r) if r.event_driven() => Some(r),
            _ => None,
        }
    }

    /// Frames per driver block when this plays on the ASIO driver.
    fn asio_block(&self) -> Option<usize> {
        match self {
            Ren::Asio(p) => Some(p.block.max(1)),
            _ => None,
        }
    }
}

struct Input {
    spec: SourceSpec,
    cap: Option<Cap>,
    rs: Option<Resampler>,
    ch: usize,
    rate: u32,
    mix_rate: u32,
    endpoint: String,
    loopback: bool,
    mic: bool,
    queue: VecDeque<f32>,
    primed: bool,
    surplus: Surplus,
    edge: Edge,
    block: Vec<f32>,
    tmp: Vec<f32>,
    /// `tmp` after resampling.
    shaped: Vec<f32>,
    next_try: Instant,
    /// The request under way with the opener, if any.
    asked: Option<u64>,
    /// Where a closed port goes; None closes it right here.
    lanes: Option<open::Lanes>,
    state: &'static str,
    detail: String,
}

/// Frames over which a skip blends the old position into the new one.
const FADE: usize = 64;
/// Frames a gap takes to die away (about 3 ms at 48 kHz), and a restart to come back.
const EDGE: usize = 128;

/// How an input hands out its frames.
#[derive(Clone, Copy)]
enum Pace {
    /// A Windows device: wait for `prime` frames, cut back past `most`.
    Device { prime: usize, most: usize },
    /// The ASIO block clock: play at once. A block of extra sound is kept until
    /// it has stayed for `window` frames, since one late tick brings one by itself.
    Lockstep { window: usize },
}

/// How many driver blocks the mix keeps ready on the ASIO clock. One or two
/// silent blocks grow it by that many; a calm stretch in which no pass came a
/// whole block late brings it back one block at a time, so the delay returns to
/// two blocks once the PC is quiet again.
struct Cushion {
    blocks: usize,
    calm_since: Instant,
    calm_need: Duration,
    /// The last change was a step back; a silent block now means it was too soon.
    came_down: bool,
}

impl Cushion {
    fn new(now: Instant) -> Self {
        Cushion { blocks: LOCKSTEP_BLOCKS, calm_since: now, calm_need: CALM_FIRST, came_down: false }
    }

    /// `missed` silent blocks since the last pass. Gives the new size if it grew.
    fn silent(&mut self, missed: usize, now: Instant) -> Option<usize> {
        if missed == 0 {
            return None;
        }
        self.calm_since = now;
        // A longer stall (a set loading) is nothing a bigger cushion would cover.
        if missed > 2 || self.blocks >= MOST_IN_HAND {
            return None;
        }
        if self.came_down {
            self.came_down = false;
            self.calm_need = (self.calm_need * 2).min(CALM_MOST);
        }
        self.blocks = (self.blocks + missed).min(MOST_IN_HAND);
        Some(self.blocks)
    }

    /// A pass found `queued` frames still waiting, in driver blocks of `block`.
    /// On time, one block has played since the last pass; two or more mean a
    /// cushion one block smaller would have run dry.
    fn seen(&mut self, queued: usize, block: usize, now: Instant) {
        if queued + block < block * self.blocks {
            self.calm_since = now;
        }
    }

    /// Not on the ASIO clock: nothing to judge by.
    fn unknown(&mut self, now: Instant) {
        self.calm_since = now;
    }

    /// Step back one block after a long enough calm. Gives the new size.
    fn settle(&mut self, now: Instant) -> Option<usize> {
        if self.blocks <= LOCKSTEP_BLOCKS || now.duration_since(self.calm_since) < self.calm_need {
            return None;
        }
        self.blocks -= 1;
        self.calm_since = now;
        self.came_down = true;
        Some(self.blocks)
    }
}

/// Tracks how much sound has waited beyond what each tick needs. Only the part
/// that never went away over the whole window is real; the rest was jitter.
#[derive(Default)]
struct Surplus {
    seen: usize,
    low: usize,
}

impl Surplus {
    /// Called once per tick of `n` frames with `extra` frames waiting beyond it.
    /// Returns how many frames to drop now.
    fn step(&mut self, extra: usize, n: usize, window: usize) -> usize {
        if extra == 0 {
            *self = Surplus::default();
            return 0;
        }
        self.low = if self.seen == 0 { extra } else { self.low.min(extra) };
        self.seen += n;
        if self.seen < window {
            return 0;
        }
        let drop = self.low;
        *self = Surplus::default();
        drop
    }
}

/// Keeps the edges of a gap soft: a gap carries on from the last sound and dies
/// away, and sound that follows a gap comes back in.
struct Edge {
    last: Vec<f32>,
    /// Frames of die-away played since the last real sound; `EDGE` means silent.
    tail: usize,
}

impl Default for Edge {
    fn default() -> Self {
        Edge { last: Vec::new(), tail: EDGE }
    }
}

impl Edge {
    /// `block` holds `k` real frames, then silence.
    fn shape(&mut self, block: &mut [f32], ch: usize, k: usize) {
        let n = block.len() / ch;
        if k > 0 {
            if self.tail > 0 {
                for f in 0..k.min(EDGE) {
                    let g = (f + 1) as f32 / EDGE as f32;
                    block[f * ch..(f + 1) * ch].iter_mut().for_each(|x| *x *= g);
                }
            }
            self.last.clear();
            self.last.extend_from_slice(&block[(k - 1) * ch..k * ch]);
            self.tail = 0;
        }
        if self.last.len() != ch {
            self.tail = EDGE;
        }
        for f in k..n {
            if self.tail >= EDGE {
                break;
            }
            self.tail += 1;
            let g = 1.0 - self.tail as f32 / EDGE as f32;
            for c in 0..ch {
                block[f * ch + c] = self.last[c] * g;
            }
        }
    }
}

/// Skip the first `drop` frames of `q` without a jump: the `fade` frames after
/// the skip blend from where the sound was to where it now is. The caller then
/// removes the `drop` frames.
fn fade_over(q: &mut [f32], ch: usize, drop: usize, fade: usize) {
    let fade = fade.min((q.len() / ch).saturating_sub(drop));
    if drop == 0 {
        return;
    }
    for i in (0..fade).rev() {
        let w = (i + 1) as f32 / (fade + 1) as f32;
        for c in 0..ch {
            let old = q[i * ch + c];
            let new = q[(drop + i) * ch + c];
            q[(drop + i) * ch + c] = old + (new - old) * w;
        }
    }
}

impl Input {
    fn new(spec: SourceSpec) -> Self {
        Input {
            spec,
            cap: None,
            rs: None,
            ch: 2,
            rate: 0,
            mix_rate: 48_000,
            endpoint: String::new(),
            loopback: false,
            mic: false,
            queue: VecDeque::new(),
            primed: false,
            surplus: Surplus::default(),
            edge: Edge::default(),
            block: Vec::new(),
            tmp: Vec::new(),
            shaped: Vec::new(),
            next_try: Instant::now(),
            asked: None,
            lanes: None,
            state: "waiting",
            detail: "Starting".into(),
        }
    }

    fn close(&mut self) {
        if let Some(c) = self.cap.take() {
            match &self.lanes {
                Some(l) => l.let_in(c),
                None => c.stop(),
            }
        }
        self.queue.clear();
        self.primed = false;
        self.surplus = Surplus::default();
        self.edge = Edge::default();
    }

    /// Take in what the opener found.
    fn land(&mut self, r: Result<(Cap, String, bool), String>, rate: u32) {
        self.asked = None;
        match r {
            Ok((cap, endpoint, loopback)) => {
                self.ch = cap.channels().max(1) as usize;
                self.rate = cap.rate();
                self.mix_rate = rate;
                self.rs = Some(Resampler::new(cap.rate(), rate, self.ch));
                // An ASIO input carries every source at once, so only the track
                // that says so counts as the mic.
                self.mic = matches!(cap, Cap::Wasapi(_)) && matches!(self.spec, SourceSpec::Device { .. }) && !loopback;
                self.endpoint = endpoint;
                self.loopback = loopback;
                self.state = "live";
                self.detail = if cap.rate() != rate { format!("Converting {} kHz to {} kHz", cap.rate() / 1000, rate / 1000) } else { String::new() };
                applog::info("routing", format!("{} joined", source_label(&self.spec)));
                self.cap = Some(cap);
                self.queue.clear();
                self.primed = false;
            }
            Err(e) => {
                self.state = if e.contains("echo") { "error" } else { "waiting" };
                self.detail = e;
            }
        }
    }

    /// Pull what the device has into the queue, at the engine rate.
    fn pull(&mut self, now: Instant) {
        let Some(cap) = self.cap.as_ref() else { return };
        self.tmp.clear();
        if let Err(e) = cap.drain(&mut self.tmp) {
            applog::info("routing", format!("{} stopped ({e}), trying again", source_label(&self.spec)));
            self.close();
            self.state = "waiting";
            self.detail = format!("{} stopped, trying again", source_label(&self.spec));
            self.next_try = now + Duration::from_secs(1);
            return;
        }
        if self.tmp.is_empty() {
            return;
        }
        match self.rs.as_mut() {
            Some(rs) => {
                if self.primed && self.spec.name().starts_with("etcher:") {
                    let target = self.mix_rate as usize * 12 / 1000;
                    rs.follow_queue(self.queue.len() / self.ch, target, self.tmp.len() / self.ch, self.rate);
                }
                self.shaped.clear();
                rs.run_into(&self.tmp, &mut self.shaped);
                self.queue.extend(self.shaped.drain(..));
            }
            None => self.queue.extend(self.tmp.drain(..)),
        }
    }

    /// Hand out `n` frames. Waits until a little has built up, lets a gap fade
    /// out and back in, and skips ahead (blended) when the source runs ahead.
    fn take(&mut self, n: usize, pace: Pace, g: &mut Glitches) {
        self.block.clear();
        self.block.resize(n * self.ch, 0.0);
        match self.cap {
            Some(Cap::Own(_)) => self.deal_own(n, g),
            Some(_) => self.deal(n, pace, g),
            None => {}
        }
    }

    /// The part of `take` for the track's own device. The device host keeps its
    /// clock in step with what is read here, so nothing is dropped or stretched.
    fn deal_own(&mut self, n: usize, g: &mut Glitches) {
        let Some(Cap::Own(own)) = self.cap.as_ref() else { return };
        let ch = self.ch;
        match self.rs.as_mut() {
            Some(rs) if self.rate != self.mix_rate => {
                for _ in 0..4 {
                    let short = n.saturating_sub(self.queue.len() / ch);
                    if short == 0 {
                        break;
                    }
                    let frames = (short * self.rate as usize).div_ceil(self.mix_rate as usize) + 1;
                    self.tmp.clear();
                    self.tmp.resize(frames * ch, 0.0);
                    let k = own.fill(&mut self.tmp);
                    self.edge.shape(&mut self.tmp, ch, k);
                    self.shaped.clear();
                    rs.run_into(&self.tmp, &mut self.shaped);
                    self.queue.extend(self.shaped.drain(..));
                }
                let have = self.queue.len().min(n * ch);
                for (d, s) in self.block.iter_mut().zip(self.queue.drain(..have)) {
                    *d = s;
                }
            }
            _ => {
                let k = own.fill(&mut self.block);
                self.edge.shape(&mut self.block, ch, k);
            }
        }
        g.in_gaps += own.new_gaps();
    }

    /// Frames waiting to be heard.
    fn waiting(&self) -> usize {
        match &self.cap {
            Some(Cap::Own(own)) => own.waiting(),
            _ => self.queue.len() / self.ch.max(1),
        }
    }

    /// The part of `take` for an open source, into the cleared `block`.
    fn deal(&mut self, n: usize, pace: Pace, g: &mut Glitches) {
        let ch = self.ch;
        let have = self.queue.len() / ch;
        let was_primed = self.primed;
        let prime = match pace {
            Pace::Device { prime, .. } => prime,
            Pace::Lockstep { .. } => 0,
        };
        if !self.primed {
            if have < prime {
                self.edge.shape(&mut self.block, ch, 0);
                return;
            }
            self.primed = true;
        }
        let (drop, k) = match pace {
            Pace::Device { prime, most } => take_plan(have, n, prime, most),
            Pace::Lockstep { window } => {
                let d = self.surplus.step(have.saturating_sub(n), n, window);
                (d, n.min(have - d))
            }
        };
        if drop > 0 {
            g.in_drops += 1;
            g.in_drop_frames += drop as u64;
        }
        fade_over(self.queue.make_contiguous(), ch, drop, FADE);
        self.queue.drain(..drop * ch);
        for (d, s) in self.block.iter_mut().zip(self.queue.drain(..k * ch)) {
            *d = s;
        }
        self.edge.shape(&mut self.block, ch, k);
        if k < n {
            if was_primed {
                g.in_gaps += 1;
            }
            self.primed = false;
        }
    }
}

/// When `have` frames wait and `n` are wanted: how many old frames to drop and
/// how many to play. A source that ran ahead past `most` is cut back to what
/// this tick needs (or `prime`, if more), so the delay never builds up.
fn take_plan(have: usize, n: usize, prime: usize, most: usize) -> (usize, usize) {
    let drop = if have > most { have - prime.max(n).min(have) } else { 0 };
    (drop, n.min(have - drop))
}

struct Output {
    want: String,
    render: Option<Ren>,
    name: String,
    rs: Option<Resampler>,
    queue: VecDeque<f32>,
    bus: Vec<f32>,
    shaped: Vec<f32>,
    /// `bus` after resampling.
    resampled: Vec<f32>,
    /// Channel routing: what the graph sends straight to each device
    /// channel this block, at the mix rate.
    direct: Vec<f32>,
    /// The stereo bus spread onto every channel plus `direct`.
    wide: Vec<f32>,
    /// Resamples `wide` (all of the device's channels) when the graph feeds it.
    rs_wide: Option<Resampler>,
    /// True when the routing graph sends anything here.
    routed: bool,
    /// Written names that landed on this one output (aliases of one device).
    aliases: Vec<String>,
    next_try: Instant,
    /// The request under way with the opener, if any.
    asked: Option<u64>,
    /// Where a closed port goes; None closes it right here.
    lanes: Option<open::Lanes>,
    state: &'static str,
    detail: String,
}

impl Output {
    fn new(want: &str) -> Self {
        Output {
            want: want.to_string(),
            render: None,
            name: String::new(),
            rs: None,
            queue: VecDeque::new(),
            bus: Vec::new(),
            shaped: Vec::new(),
            resampled: Vec::new(),
            direct: Vec::new(),
            wide: Vec::new(),
            rs_wide: None,
            routed: false,
            aliases: vec![want.to_lowercase()],
            next_try: Instant::now(),
            asked: None,
            lanes: None,
            state: "waiting",
            detail: "Starting".into(),
        }
    }

    /// Whether a written device name lands on this output: one of its
    /// aliases (lower-cased), or the name it was asked for / opened as.
    fn matches(&self, lower: &str, dev: &str) -> bool {
        self.aliases.iter().any(|a| a == lower) || self.want.eq_ignore_ascii_case(dev) || self.name.eq_ignore_ascii_case(dev)
    }

    /// Take in what the opener found.
    fn land(&mut self, opened: Result<(String, Ren), String>, rate: u32) {
        self.asked = None;
        match opened {
            Ok((name, r)) => {
                self.rs = Some(Resampler::new(rate, r.rate(), 2));
                let ch = r.channels().max(1) as usize;
                self.rs_wide = Some(Resampler::new(rate, r.rate(), ch));
                // Room for the biggest block (a twentieth of a second), so the
                // routing buffers never grow during play.
                let most = (rate.max(r.rate()) as usize / 20 + 8) * ch;
                self.direct.reserve(most);
                self.wide.reserve(most);
                self.shaped.reserve(most);
                self.state = "live";
                let mut detail = if r.rate() != rate { format!("Converting {} kHz to {} kHz", rate / 1000, r.rate() / 1000) } else { String::new() };
                if r.exclusive() {
                    detail = if detail.is_empty() { "Exclusive".into() } else { format!("Exclusive. {detail}") };
                }
                if let Some(n) = r.note() {
                    detail = if detail.is_empty() { n.to_string() } else { format!("{n} {detail}") };
                }
                self.detail = detail;
                applog::info("routing", format!("playing to {} ({} ch, {} Hz)", router::short(&name), r.channels(), r.rate()));
                self.name = name;
                self.render = Some(r);
                self.queue.clear();
            }
            Err(e) => {
                self.state = "error";
                self.detail = e;
            }
        }
    }

    fn close(&mut self) {
        if let Some(r) = self.render.take() {
            match &self.lanes {
                Some(l) => l.let_out(r),
                None => r.stop(),
            }
        }
        self.queue.clear();
    }

    fn ch(&self) -> usize {
        self.render.as_ref().map(|r| r.channels().max(1) as usize).unwrap_or(2)
    }

    /// Frames waiting to play: in the device, plus ours not yet written.
    fn backlog(&self) -> Option<(usize, u32)> {
        let r = self.render.as_ref()?;
        let q = r.queued().ok()? as usize;
        Some((q + self.queue.len() / self.ch(), r.rate()))
    }

    /// Frames that may wait on our side of a device with its own clock. Etcher's own devices take every block at
    /// once and look after the wait themselves, so nothing sent to them is ever cut.
    fn keep(&self, target_ms: usize) -> usize {
        match self.render {
            Some(Ren::Own(_)) => usize::MAX,
            _ => self.backlog().map_or(0, |(_, rate)| rate as usize * (target_ms * 2 + 20) / 1000),
        }
    }

    /// Send this tick's bus to the device. Returns false when the device went away.
    /// `keep_frames` caps what waits on our side; for a strip in step with the
    /// ASIO clock it caps the whole wait, the driver's ring included.
    /// A cut skips queued sound with a short blend, and is counted in `g`.
    fn flush(&mut self, keep_frames: usize, lockstep: bool, is_clock: bool, g: &mut Glitches) -> bool {
        let Some(r) = self.render.as_ref() else { return true };
        let ch = r.channels().max(1) as usize;
        // With channel routing the stereo mix is spread onto every channel at
        // the mix rate, the graph's channels added, and all of it resampled
        // together, so both reach the device in step.
        let wide = self.routed && self.direct.len() == self.bus.len() / 2 * ch;
        if wide {
            from_stereo(&self.bus, ch, &mut self.wide);
            add(&self.direct, &mut self.wide);
        }
        let rs = if wide { self.rs_wide.as_mut() } else { self.rs.as_mut() };
        match rs {
            Some(rs) => {
                if !is_clock {
                    if let Some(event) = r.event_output() {
                        let queued = event.queued().unwrap_or(0) as usize + self.queue.len() / ch;
                        rs.follow_queue(queued, event.capacity() * 3 / 4, self.bus.len() / 2, r.rate());
                    } else if let Some(Ok(s)) = r.ring().map(|f| f.status()) {
                        // Follow the app that reads the input, so its ring neither runs dry nor piles up.
                        if s.reading {
                            let queued = s.queued as usize + self.queue.len() / ch;
                            rs.follow_queue(queued, crate::ringfeed::TARGET_QUEUED, self.bus.len() / 2, r.rate());
                        }
                    }
                }
                if wide {
                    self.shaped.clear();
                    rs.run_into(&self.wide, &mut self.shaped);
                } else {
                    self.resampled.clear();
                    rs.run_into(&self.bus, &mut self.resampled);
                    from_stereo(&self.resampled, ch, &mut self.shaped);
                }
            }
            None if wide => {
                self.shaped.clear();
                self.shaped.extend_from_slice(&self.wide);
            }
            None => from_stereo(&self.bus, ch, &mut self.shaped),
        }
        self.queue.extend(self.shaped.drain(..));
        let ahead = if lockstep { r.queued().unwrap_or(0) as usize } else { 0 };
        let waiting = self.queue.len() / ch;
        let over = (ahead + waiting).saturating_sub(keep_frames).min(waiting.saturating_sub(FADE));
        if over > 0 {
            fade_over(self.queue.make_contiguous(), ch, over, FADE);
            self.queue.drain(..over * ch);
            g.out_trims += 1;
            g.out_trim_frames += over as u64;
        }
        let data = self.queue.make_contiguous();
        match r.write(data) {
            Ok(k) => {
                self.queue.drain(..k * ch);
                true
            }
            Err(_) => false,
        }
    }
}

fn block_for<'a>(ins: &'a HashMap<String, Input>, key: &mut String, t: &Track) -> Option<Block<'a>> {
    source_key_into(t.from.as_ref()?, key);
    let i = ins.get(key.as_str())?;
    i.cap.as_ref()?;
    Some(Block { raw: &i.block, ch: i.ch, mic: t.mic.unwrap_or(i.mic) })
}

// ------------------------------------------------------------- recording

struct Take {
    /// The rate its file was made at.
    rate: u32,
    tx: Option<mpsc::SyncSender<Vec<f32>>>,
    frames: u64,
    dropped: u64,
    err: Arc<Mutex<Option<String>>>,
    handle: Option<std::thread::JoinHandle<(PathBuf, u64, Option<String>)>>,
    path: PathBuf,
}

impl Take {
    /// Remember the first failure for the status readout, once.
    fn note_error(&self, msg: &str) {
        if let Ok(mut slot) = self.err.lock() {
            if slot.is_none() {
                *slot = Some(msg.to_string());
            }
        }
    }
}

fn stamp() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}.{:02}.{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

fn clean_name(s: &str) -> String {
    let c: String = s.chars().map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let c = c.trim().to_string();
    if c.is_empty() {
        "Track".into()
    } else {
        c
    }
}

/// Start writing one strip's recording on its own thread.
fn start_take(path: PathBuf, rate: u32) -> Result<Take, String> {
    let mut w = wav::Writer::create(path.clone(), rate, 2)?;
    // Bounded, so a stuck disk drops blocks (counted on the Take) instead
    // of growing memory without limit on the mix thread.
    let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(256);
    let err = Arc::new(Mutex::new(None));
    let thread_err = Arc::clone(&err);
    let take_path = path.clone();
    let handle = std::thread::Builder::new()
        .name("recorder".into())
        .spawn(move || {
            let mut failed = false;
            for block in rx {
                if !failed {
                    if let Err(e) = w.write(&block) {
                        let msg = format!("can't write {}: {e}", path.display());
                        applog::error("recording", msg.clone());
                        if let Ok(mut slot) = thread_err.lock() {
                            if slot.is_none() {
                                *slot = Some(msg);
                            }
                        }
                        failed = true;
                    }
                }
            }
            let frames = w.frames_written();
            let first_error = thread_err.lock().ok().and_then(|slot| slot.clone());
            match w.finish() {
                Ok(_) => (path, frames, first_error),
                Err(e) => {
                    let msg = format!("can't finish {}: {e}", path.display());
                    (path, frames, first_error.or(Some(msg)))
                }
            }
        })
        .map_err(|e| {
            let _ = std::fs::remove_file(&take_path);
            e.to_string()
        })?;
    Ok(Take { rate, tx: Some(tx), frames: 0, dropped: 0, err, handle: Some(handle), path: take_path })
}

/// Close one take and wait (briefly) for its thread to drain and finish the
/// file. A take that will not drain is logged and left writing on its own;
/// a zero-frame take's file is deleted.
fn finish_take(mut t: Take) {
    let Some(handle) = t.handle.take() else { return };
    t.tx.take();
    let path = t.path.clone();
    let slot_error = t.err.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(handle.join());
    });
    match done_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok((p, frames, first_error))) => {
            let err = first_error.or(slot_error);
            if frames == 0 {
                let _ = std::fs::remove_file(&p);
                if let Some(e) = err {
                    applog::error("recording", e);
                }
            } else if let Some(e) = err {
                applog::error("recording", e);
            } else {
                applog::info("recording", format!("saved {}", p.display()));
            }
        }
        Ok(Err(_)) => applog::error("recording", format!("the recorder thread for {} stopped unexpectedly", path.display())),
        Err(_) => applog::error("recording", format!("{} did not finish within 5 seconds; it is still writing on its own", path.display())),
    }
}

/// Finish every take made at another rate: one file can hold only one, and
/// carrying on would play back at the wrong speed. True when any were
/// closed, so the caller starts new files for the strips still recording.
fn split_takes(takes: &mut HashMap<String, Take>, rate: u32) -> bool {
    let old: Vec<String> = takes.iter().filter(|(_, t)| t.rate != rate).map(|(id, _)| id.clone()).collect();
    for id in &old {
        if let Some(t) = takes.remove(id) {
            applog::warn("recording", format!("the sample rate changed from {} to {rate} Hz, so {} ends here and a new file carries on", t.rate, t.path.display()));
            finish_take(t);
        }
    }
    !old.is_empty()
}

/// Move the whole engine to a new sample rate: rebuild the chains at it and
/// reopen every port now, the way a master-device swap does.
fn reclock_to(mixer: &mut Mixer, inputs: &mut HashMap<String, Input>, outputs: &mut HashMap<String, Output>, rate: &mut u32, want: u32, now: Instant) {
    if want == 0 || want == *rate {
        return;
    }
    *rate = want;
    mixer.set_rate(want);
    for i in inputs.values_mut() {
        i.close();
        i.next_try = now;
    }
    for o in outputs.values_mut() {
        o.close();
        o.next_try = now;
    }
}

// ------------------------------------------------------------- the engine loop

/// Run a session until `ctl.stop` is set. A new session put in
/// `ctl.pending` swaps in on the next block without stopping the sound.
pub fn run_until(first: Session, ctl: &Ctl, bank: &Bank) -> Result<(), String> {
    wasapi::init_com();
    fx::flush_denormals();
    first.check()?;
    let mut s = first;
    let rate_of = |s: &Session| -> u32 {
        let t = bare(&s.master.to);
        if asio::is_asio(t) {
            return asio::running_rate(t).unwrap_or(48_000);
        }
        let dev = if t.is_empty() {
            None
        } else if t.eq_ignore_ascii_case("default") {
            wasapi::default_device(Flow::Render).ok()
        } else {
            wasapi::find_device(t, Flow::Render).ok()
        };
        dev.and_then(|(_, d)| wasapi::mix_format(&d).ok()).map(|(_, r)| r).unwrap_or(48_000)
    };
    let mut rate = rate_of(&s);
    // Looks for missing devices and apps off this thread; stops with the mixer.
    let probe = probe::Probe::start();
    // Opens and closes devices off this thread.
    let mut opener = open::Opener::start();
    // Windows' default playing device as last looked up (None: not yet).
    let mut default_out: Option<Option<String>> = None;
    let mut mixer = Mixer::new(rate);
    mixer.set_workers(pool::default_workers());
    let mut inputs: HashMap<String, Input> = HashMap::new();
    let mut outputs: HashMap<String, Output> = HashMap::new();
    let mut takes: HashMap<String, Take> = HashMap::new();
    let mut files: Vec<String> = Vec::new();
    let mut open_outs: Vec<String> = Vec::new();
    let mut ports_changed = true;
    let mut graph = true;
    // The channel routing table being played, swapped in from `ctl.routing`.
    let mut table: Option<Box<crate::routing_live::Table>> = None;
    let mut routed_dirty = true;
    // The wanted cue device as handed over, the device actually playing after
    // the collision guard, and whether the guard must run again (a new wanted
    // device or a new session can block or free it).
    let mut cue_wanted = String::new();
    let mut cue_live = String::new();
    let mut cue_blocked_prev = false;
    let mut cue_prev_wanted = String::new();
    let mut cue_dirty = true;
    let mut cue_check = false;
    let mut wall = Instant::now();
    let mut wall_acc = 0f64;
    let mut last_pub = Instant::now() - Duration::from_secs(1);
    let mut g = Glitches::default();
    let mut told = Glitches::default();
    let mut last_told = Instant::now() - GLITCH_TELL;
    let underruns0 = asio::underruns();
    let driver_late0 = asio::driver_late();
    let in_drops0 = asio::input_drops();
    let mut seen_short = underruns0;
    let mut cushion = Cushion::new(Instant::now());
    // Kept between blocks so the mix thread builds no strings per block.
    let mut master_key = String::new();
    let mut clock_key: Option<String> = None;
    let mut out_key = String::new();
    let mut in_key = String::new();
    // Which MIDI ports are open, looked up at most once a second for the strips.
    let mut midi_open: Vec<String> = Vec::new();
    let mut midi_deck = String::new();
    let mut midi_seen: Option<Instant> = None;
    // The status being filled in, and whether it still waits for a free moment
    // to be swapped in (the app may be reading the other copy).
    let mut back = Live::default();
    let mut unsent = false;
    let mut rec_dirty = true;
    let mut was_recording = false;
    applog::info("routing", format!("mixer started: {} tracks, {} returns, master to {}", s.tracks.len(), s.returns.len(), router::short(&s.master.to)));

    unsafe {
        windows::Win32::Media::timeBeginPeriod(1);
    }
    // Register the mix thread with the Windows audio scheduler ("Pro Audio"),
    // the way DAWs do, so a busy game never makes it late. Only this thread.
    let mmcss = unsafe {
        let mut task = 0u32;
        windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut task).ok()
    };
    let result: Result<(), String> = loop {
        if ctl.stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        let now = Instant::now();
        if let Ok(mut p) = ctl.pending.try_lock() {
            if let Some(next) = p.take() {
                if next.master.to != s.master.to {
                    // A device still to open brings its rate when it lands.
                    let to = bare(&next.master.to);
                    let r = if to.is_empty() { Some(48_000) } else { output_key_of(&outputs, to).and_then(|k| outputs[&k].render.as_ref().map(Ren::rate)) };
                    if let Some(r) = r {
                        reclock_to(&mut mixer, &mut inputs, &mut outputs, &mut rate, r, now);
                    }
                }
                s = next;
                graph = true;
                cue_dirty = true;
            }
        }
        // The driver itself may have changed rate under the engine (its own
        // settings, another app): follow it instead of resampling forever.
        // Read from the open port, so no lock is shared with whoever starts,
        // looks up or changes the driver. (`master_key` is stale under `graph`.)
        if !graph {
            if let Some(driver_rate) = outputs.get(&master_key).and_then(|o| o.render.as_ref()).and_then(Ren::driver_rate) {
                reclock_to(&mut mixer, &mut inputs, &mut outputs, &mut rate, driver_rate, now);
            }
        }
        if ctl.routing.take(&mut table) {
            routed_dirty = true;
            // A new routing output can collide with (or free) the cue
            // device, so the guard runs again against the new table.
            cue_dirty = true;
        }
        if let Ok(mut q) = ctl.cue.try_lock() {
            if let Some(dev) = q.take() {
                let want = bare(&dev).trim().to_string();
                if want != cue_wanted {
                    cue_wanted = want;
                    cue_dirty = true;
                }
            }
        }
        if let Ok(mut q) = ctl.pdc.try_lock() {
            if let Some(on) = q.take() {
                mixer.set_pdc(on);
            }
        }
        if let Ok(mut q) = ctl.preview.try_lock() {
            if let Some(p) = q.take() {
                mixer.set_preview(p);
            }
        }
        while let Some(l) = opener.landed() {
            match l {
                open::Landed::Default(name) => {
                    if default_out.as_ref() != Some(&name) {
                        default_out = Some(name);
                        cue_check = true;
                    }
                }
                open::Landed::Out { key, id, got } => {
                    if outputs.get(&key).and_then(|o| o.asked) != Some(id) {
                        if let Ok((_, r)) = got {
                            opener.lanes.let_out(r);
                        }
                        continue;
                    }
                    // Only the master output's rate moves the engine: a secondary
                    // device at another rate is resampled.
                    if let Ok((_, r)) = &got {
                        if output_key_of(&outputs, bare(&s.master.to)).as_deref() == Some(key.as_str()) {
                            reclock_to(&mut mixer, &mut inputs, &mut outputs, &mut rate, r.rate(), now);
                        }
                    }
                    if let Some(o) = outputs.get_mut(&key) {
                        o.land(got, rate);
                        ports_changed = true;
                    }
                }
                open::Landed::In { key, id, got } => match inputs.get_mut(&key).filter(|i| i.asked == Some(id)) {
                    Some(i) => {
                        i.land(got, rate);
                        // The echo guard below looks again: an output may
                        // have opened meanwhile.
                        ports_changed = true;
                    }
                    None => {
                        if let Ok((c, ..)) = got {
                            opener.lanes.let_in(c);
                        }
                    }
                },
            }
        }
        if cue_dirty {
            cue_dirty = false;
            cue_check = true;
            if !cue_wanted.is_empty() {
                opener.ask_default();
            }
        }
        if cue_check {
            cue_check = false;
            // Outputs sum per device name, so a cue device the session already
            // plays into (master included, or a routing-graph output) would
            // put the private solo on air. Pause cue while it collides; one
            // warning per change into that state, and the graph rebuild
            // below opens or closes the output. "default" is resolved to
            // its real endpoint name by the opener (asked on a change; the
            // guard runs again when a new name lands, and cue waits for the
            // first one), and already-open endpoints count under their real
            // names, so an alias on either side cannot slip the solo out.
            let default_name = default_out.clone().flatten();
            let (_, graph_outs) = crate::routing_live::Table::devices(&s.routing);
            let wanted_outs: HashSet<String> = s.outputs().iter().map(|o| output_key(o)).chain(graph_outs.iter().map(|o| output_key(o))).collect();
            let extra: Vec<String> = outputs.values().filter(|o| o.render.is_some() && wanted_outs.contains(&output_key(&o.want))).map(|o| o.name.clone()).filter(|n| !n.is_empty()).collect();
            let blocked = cue_blocked_for(&s, &cue_wanted, default_name.as_deref(), &extra);
            if blocked && (!cue_blocked_prev || cue_wanted != cue_prev_wanted) {
                applog::warn("routing", format!("cue output \"{}\" also plays the mix, so cue is paused while it does", cue_wanted));
            }
            cue_blocked_prev = blocked;
            cue_prev_wanted.clone_from(&cue_wanted);
            let live = if blocked || default_out.is_none() { String::new() } else { cue_wanted.clone() };
            if live != cue_live {
                cue_live = live;
                mixer.set_cue(&cue_live);
                graph = true;
            }
        }
        if let Ok(mut q) = ctl.clips.try_lock() {
            for cmd in q.drain(..) {
                mixer.clip(cmd);
            }
        }
        mixer.midi_pull();
        if graph {
            graph = false;
            rec_dirty = true;
            mixer.prune(&s);
            // The routing graph's devices open like any strip's.
            let (graph_in, graph_out) = crate::routing_live::Table::devices(&s.routing);
            let graph_in: Vec<SourceSpec> = graph_in.into_iter().map(|device| SourceSpec::Device { device: device.trim().to_string() }).collect();
            let want_in: HashSet<String> = s.tracks.iter().filter_map(|t| t.from.as_ref()).chain(graph_in.iter()).map(source_key).collect();
            inputs.retain(|k, i| {
                let keep = want_in.contains(k);
                if !keep {
                    i.close();
                }
                keep
            });
            for f in s.tracks.iter().filter_map(|t| t.from.as_ref()).chain(graph_in.iter()) {
                inputs.entry(source_key(f)).or_insert_with(|| Input { lanes: Some(opener.lanes.clone()), ..Input::new(f.clone()) });
            }
            let mut all_out = s.outputs();
            for d in graph_out {
                let d = bare(&d).to_string();
                let key = output_key(&d);
                if !all_out.iter().any(|o| output_key(o) == key) {
                    all_out.push(d);
                }
            }
            // The cue output opens like any other, so the loopback guard below
            // sees it too. The collision guard has already cleared `cue_live`
            // on a clash, so this never re-adds a device in use.
            if !cue_live.is_empty() {
                let key = output_key(&cue_live);
                if !all_out.iter().any(|o| output_key(o) == key) {
                    all_out.push(cue_live.clone());
                }
            }
            // One device, one output, however its name is spelled: group the
            // wanted names by canonical key, keeping every spelling as an
            // alias the mix lookups can find it by.
            let mut grouped: Vec<(String, String, Vec<String>)> = Vec::new();
            for o in &all_out {
                let key = output_key(o);
                let lower = o.trim().to_lowercase();
                match grouped.iter_mut().find(|(k, _, _)| *k == key) {
                    Some((_, _, aliases)) => {
                        if !aliases.contains(&lower) {
                            aliases.push(lower);
                        }
                    }
                    None => grouped.push((key, o.clone(), vec![lower])),
                }
            }
            let want_out: HashSet<String> = grouped.iter().map(|(k, _, _)| k.clone()).collect();
            outputs.retain(|k, o| {
                let keep = want_out.contains(k);
                if !keep {
                    o.close();
                }
                keep
            });
            for (key, rep, aliases) in grouped {
                let o = outputs.entry(key).or_insert_with(|| Output { lanes: Some(opener.lanes.clone()), ..Output::new(&rep) });
                o.aliases = aliases;
            }
            ports_changed = true;
            routed_dirty = true;
        }
        if routed_dirty {
            routed_dirty = false;
            for (k, o) in outputs.iter_mut() {
                o.routed = table.as_ref().is_some_and(|t| t.feeds(k));
            }
        }

        // Ask for what is waiting; it lands above in a later pass.
        // A missing device is looked for by the probe helper, never here: walking
        // Windows' device list on this thread made a click on every retry.
        for (key, o) in outputs.iter_mut() {
            if o.render.is_none() && o.asked.is_none() && now >= o.next_try {
                o.next_try = now + RETRY;
                let need = probe::Need::for_output(bare(&o.want));
                match need.as_ref().map(|n| probe.check(n)) {
                    Some(None) => o.next_try = now + PROBE_WAIT,
                    Some(Some(false)) => {
                        o.state = "error";
                        o.detail = need.as_ref().map(probe::Need::missing).unwrap_or_default();
                    }
                    _ => {
                        if let Some(n) = need.as_ref() {
                            probe.tried(n);
                        }
                        o.asked = Some(opener.open_out(key, bare(&o.want)));
                    }
                }
            }
        }
        if ports_changed {
            ports_changed = false;
            open_outs = outputs
                .values()
                .filter_map(|o| match o.render.as_ref()? {
                    Ren::Own(_) => Some(format!("{RECORDING}{}", o.name)),
                    _ => Some(o.name.clone()),
                })
                .collect();
            // Which output sets the pace changes only with the ports.
            match output_key_of(&outputs, bare(&s.master.to)) {
                Some(k) => master_key = k,
                None => {
                    master_key.clear();
                    push_lower(bare(&s.master.to), &mut master_key);
                }
            }
            clock_key = if outputs.get(&master_key).map(|o| o.render.is_some()).unwrap_or(false) {
                Some(master_key.clone())
            } else {
                let mut ks: Vec<&String> = outputs.iter().filter(|(_, o)| o.render.is_some()).map(|(k, _)| k).collect();
                // a return's own device keeps no pace, so any other goes first
                ks.sort_by_key(|k| (matches!(outputs[*k].render, Some(Ren::Own(_))), *k));
                ks.first().map(|k| (*k).clone())
            };
            // An output that opened after an input can close the loop.
            for i in inputs.values_mut() {
                if i.cap.is_some() && loops_back(&i.endpoint, i.loopback, &open_outs) {
                    i.close();
                    i.state = "error";
                    i.detail = format!("Etcher plays into {}, so it would echo forever", router::short(&i.endpoint));
                    i.next_try = now + RETRY;
                }
            }
        }
        for (key, i) in inputs.iter_mut() {
            if i.cap.is_none() && i.asked.is_none() && now >= i.next_try {
                i.next_try = now + RETRY;
                let need = probe::Need::for_source(&i.spec);
                match need.as_ref().map(|n| probe.check(n)) {
                    Some(None) => i.next_try = now + PROBE_WAIT,
                    Some(Some(false)) => {
                        if i.state != "error" {
                            i.state = "waiting";
                            i.detail = need.as_ref().map(probe::Need::missing).unwrap_or_default();
                        }
                    }
                    _ => {
                        if let Some(n) = need.as_ref() {
                            probe.tried(n);
                        }
                        i.asked = Some(opener.open_in(key, &i.spec, &open_outs));
                    }
                }
            }
        }
        let tick_start = Instant::now();

        // How much to make: keep the pacing device a little ahead.
        let lat = wasapi::latency_ms().clamp(10, 50) as usize;
        let target_ms = lat + 5;
        let clock = clock_key.as_ref().and_then(|k| outputs.get(k));
        let audio_event = clock.and_then(|o| o.render.as_ref()).and_then(Ren::event_output);
        // On the ASIO driver the mix runs in step with it: wake on each block and
        // keep two blocks in hand (one playing, one ready), like a DAW does.
        let clock_block = clock_key.as_ref().and_then(|k| outputs.get(k)).and_then(|o| o.render.as_ref()).and_then(|r| r.asio_block());
        // One or two silent blocks mean the PC kept the mix (or the driver) waiting
        // a little longer than the cushion: keep that many more in hand. Made
        // here, before the pass, the refill also uses the input that piled up
        // meanwhile, so no input skip follows a quarter second later. After a
        // calm stretch it steps back one block (see `Cushion`).
        let short_now = asio::underruns();
        let missed = short_now.saturating_sub(seen_short) as usize;
        seen_short = short_now;
        if let Some(b) = clock_block {
            let ms = |k: usize| b * k * 1000 / rate.max(1) as usize;
            if let Some(k) = cushion.silent(missed, now) {
                applog::info("routing", format!("A block came late and played silence; keeping {k} blocks ready ({} ms) until the PC is calm again", ms(k)));
            } else if let Some(k) = cushion.settle(now) {
                applog::info("routing", format!("Calm for a while; back to {k} blocks ready ({} ms)", ms(k)));
            }
        } else {
            cushion.unknown(now);
        }
        let in_hand = cushion.blocks;
        let mut n = match clock_key.as_ref().and_then(|k| outputs.get(k)).and_then(|o| o.backlog()) {
            Some((queued, dev_rate)) => {
                wall = now;
                wall_acc = 0.0;
                let target = match clock_block {
                    Some(b) => {
                        cushion.seen(queued, b, now);
                        b * in_hand
                    }
                    None => audio_event.map_or(dev_rate as usize * target_ms / 1000, Render::capacity),
                };
                let short = target.saturating_sub(queued);
                ((short as u64 * rate as u64 + dev_rate as u64 - 1) / dev_rate.max(1) as u64) as usize
            }
            None => {
                wall_acc += now.duration_since(wall).as_secs_f64() * rate as f64;
                wall = now;
                let k = wall_acc.floor();
                wall_acc -= k;
                k as usize
            }
        };
        n = n.min(rate as usize / 20);
        // The inputs are read after the output's backlog. A driver block that
        // lands between the two then only leaves extra input for the next pass.
        // Read the other way round, the backlog counted a block the input had
        // missed: a gap, two blocks to make in the time of one (silence on
        // every output), and a skip later on.
        for i in inputs.values_mut() {
            i.pull(now);
        }

        if n > 0 {
            let prime = rate as usize * lat.max(15) / 1000;
            let most = prime + rate as usize * (lat * 4).max(80) / 1000;
            for i in inputs.values_mut() {
                // An ASIO input fills in the same block that wakes us: play it now.
                // A block that ran ahead is let go only once it has stayed for a
                // quarter of a second, or it would wait for the rest of the session.
                let pace = match (clock_block, i.cap.as_ref().map(|c| c.is_asio()).unwrap_or(false)) {
                    (Some(_), true) => Pace::Lockstep { window: rate as usize / 4 },
                    _ if i.spec.name().starts_with("etcher:") => Pace::Device { prime: rate as usize / 20, most: rate as usize / 10 },
                    _ => Pace::Device { prime, most },
                };
                i.take(n, pace, &mut g);
            }
            for o in outputs.values_mut() {
                o.bus.clear();
                o.bus.resize(n * 2, 0.0);
            }
            let recording = ctl.recording.load(Ordering::Relaxed);
            if recording != was_recording {
                was_recording = recording;
                rec_dirty = true;
            }
            let split = recording && split_takes(&mut takes, rate);
            rec_dirty |= split;
            // Which strips are armed changes only with the graph or the record
            // button, so the takes are looked at then, not every block.
            if recording && rec_dirty {
                rec_dirty = false;
                let armed: Vec<(String, String)> = s
                    .tracks
                    .iter()
                    .filter(|t| t.arm)
                    .map(|t| (t.id.clone(), t.name.clone()))
                    .chain(s.returns.iter().filter(|r| r.arm).map(|r| (r.id.clone(), r.name.clone())))
                    .chain(s.groups.iter().filter(|g| g.arm).map(|g| (g.id.clone(), g.name.clone())))
                    .chain(s.master.arm.then(|| (MASTER.to_string(), "Main".to_string())))
                    .collect();
                let gone: Vec<String> = takes.keys().filter(|id| !armed.iter().any(|(a, _)| a == id.as_str())).cloned().collect();
                for id in gone {
                    if let Some(t) = takes.remove(&id) {
                        finish_take(t);
                    }
                }
                for (id, name) in armed {
                    if takes.contains_key(&id) {
                        continue;
                    }
                    // After a split the first half stays in the list.
                    if takes.is_empty() && !split {
                        files.clear();
                    }
                    // A name is never reused: two takes in the same second, or two strips with the
                    // same name, would otherwise open the same file and one take would overwrite the other.
                    let base = format!("{} {}", stamp(), clean_name(&name));
                    let mut p = ctl.rec_dir.join(format!("{base}.wav"));
                    let mut n = 2;
                    while p.exists() {
                        p = ctl.rec_dir.join(format!("{base} ({n}).wav"));
                        n += 1;
                    }
                    match start_take(p.clone(), rate) {
                        Ok(t) => {
                            files.push(p.to_string_lossy().into_owned());
                            takes.insert(id, t);
                        }
                        Err(e) => {
                            applog::error("recording", e);
                            ctl.recording.store(false, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            } else if !recording && !takes.is_empty() {
                let done: Vec<Take> = takes.drain().map(|(_, t)| t).collect();
                for t in done {
                    finish_take(t);
                }
            }

            let ins = &inputs;
            let mut source = |t: &Track| block_for(ins, &mut in_key, t);
            let outs = &mut outputs;
            let mut out = |d: &str, buf: &[f32]| {
                out_key.clear();
                push_lower(d, &mut out_key);
                if let Some(o) = find_output_mut(&mut *outs, &out_key, d) {
                    add(buf, &mut o.bus);
                }
            };
            let tk = &mut takes;
            let mut rec = |id: &str, buf: &[f32]| {
                if let Some(t) = tk.get_mut(id) {
                    let frames = (buf.len() / 2) as u64;
                    let sent = match t.tx.as_ref() {
                        Some(tx) => Some(tx.try_send(buf.to_vec())),
                        None => None,
                    };
                    match sent {
                        Some(Ok(())) => t.frames += frames,
                        Some(Err(mpsc::TrySendError::Full(_))) => {
                            t.dropped += 1;
                            t.note_error("Recording fell behind, so some sound was not saved");
                        }
                        Some(Err(mpsc::TrySendError::Disconnected(_))) => {
                            t.dropped += 1;
                            t.note_error("The recording thread stopped, so some sound was not saved");
                        }
                        None => {}
                    }
                }
            };
            mixer.tick(&s, n, bank, &mut source, &mut out, &mut rec);

            // Channel routing: each input channel straight onto its device
            // channels, with the point's multiplier. No allocation: the
            // buffers were sized when the device opened.
            for o in outputs.values_mut() {
                if o.routed {
                    let ch = o.ch();
                    o.direct.clear();
                    o.direct.resize(n * ch, 0.0);
                }
            }
            if let Some(t) = table.as_deref() {
                for l in &t.links {
                    let (Some(i), Some(o)) = (inputs.get(l.in_key.as_str()), outputs.get_mut(l.out_key.as_str())) else { continue };
                    if i.cap.is_none() || o.render.is_none() || !o.routed {
                        continue;
                    }
                    let ch = o.ch();
                    crate::routing_live::mix_into(&i.block, i.ch, &mut o.direct, ch, &l.points);
                }
            }

            for (key, o) in &mut outputs {
                let step = clock_block.and(o.render.as_ref().and_then(|r| r.asio_block()));
                let keep = match step {
                    Some(b) => b * (in_hand + 1),
                    None => o.keep(target_ms as usize),
                };
                if !o.flush(keep, step.is_some(), clock_key.as_ref() == Some(key), &mut g) {
                    applog::info("routing", format!("{} went away, trying again", router::short(&o.name)));
                    o.close();
                    o.state = "waiting";
                    o.detail = "The device went away, trying again".into();
                    o.next_try = now + Duration::from_secs(1);
                    ports_changed = true;
                }
            }
            let took_ms = tick_start.elapsed().as_secs_f32() * 1000.0;
            g.worst_tick_ms = g.worst_tick_ms.max(took_ms);
            if clock_block.map(|b| took_ms > b as f32 * 1000.0 / rate.max(1) as f32).unwrap_or(false) {
                g.late_ticks += 1;
            }
        }

        // Fill the status every 40 ms into the copy we keep, then swap it in
        // only if the app is not reading right now. The mix thread never waits
        // on a lock the web server can hold, and builds no new strings here.
        if !unsent && now.duration_since(last_pub) >= Duration::from_millis(40) {
            last_pub = now;
            unsent = true;
            g.out_underruns = asio::underruns().saturating_sub(underruns0);
            g.asio_in_drops = asio::input_drops().saturating_sub(in_drops0);
            g.driver_late = asio::driver_late().saturating_sub(driver_late0);
            g.worst_gap_ms = asio::worst_gap_ms();
            g.blocks_in_hand = in_hand as u64;
            mixer.note_glitches(&mut g);
            if g.total() > told.total() && now.duration_since(last_told) >= GLITCH_TELL && applog::try_warn("routing", g.since(&told)) {
                told.copy_from(&g);
                last_told = now;
            }
            let l = &mut back;
            l.rate = rate;
            l.recording = !takes.is_empty();
            l.rec_error = takes.values().find_map(|t| t.err.lock().unwrap_or_else(|e| e.into_inner()).clone());
            l.rec_dropped = takes.values().map(|t| t.dropped).sum();
            if l.files != files {
                l.files.clone_from(&files);
            }
            l.glitches.copy_from(&g);
            put(&mut l.clock, clock_key.as_ref().and_then(|k| outputs.get(k)).map(|o| o.name.as_str()).unwrap_or("the PC clock"));
            let ahead_out = clock_key.as_ref().and_then(|k| outputs.get(k)).and_then(|o| o.backlog()).map(|(q, _)| q).unwrap_or(0);
            // Compensation holds every track back by its target, so the
            // honest total includes it while PDC is on. On the ASIO clock
            // the input term is the lockstep ASIO inputs only: a Windows
            // input's prime sits in `in_wait_ms` instead of masking the
            // cushion `delay_ms` is meant to prove.
            let pdc_frames = if mixer.pdc_on { mixer.pdc_target_t + mixer.pdc_target_r } else { 0 };
            let (delay_ms, in_wait_ms, out_ahead_ms) = delay_ms_parts(inputs.values().filter_map(|i| i.cap.as_ref().map(|c| (c.is_asio(), i.waiting()))), clock_block.is_some(), ahead_out, pdc_frames, rate);
            l.delay_ms = delay_ms;
            l.arr = mixer.arr_live();
            l.in_wait_ms = in_wait_ms;
            l.out_ahead_ms = out_ahead_ms;
            l.block = clock_block.unwrap_or(0);
            l.strips.resize_with(s.tracks.len() + s.returns.len() + s.groups.len() + 1, StripLive::default);
            let mut at = 0;
            if s.tracks.iter().any(Track::is_midi) && midi_seen.map_or(true, |t| now.duration_since(t) >= Duration::from_secs(1)) {
                midi_seen = Some(now);
                midi_open = crate::miditrack::open_ports();
                midi_deck = crate::midi::load().map(|c| c.port).unwrap_or_default();
            }
            for t in &s.tracks {
                let st = &mut l.strips[at];
                at += 1;
                let midi_detail;
                let (state, detail) = if t.is_midi() {
                    let has = mixer.midi_has_instrument(bank, &t.id, &t.effects);
                    let (state, d) = midi_status(t, has, &midi_open, &midi_deck);
                    midi_detail = d;
                    (state, midi_detail.as_str())
                } else {
                    match t.from.as_ref() {
                        None => ("off", "No input"),
                        Some(f) => {
                            source_key_into(f, &mut in_key);
                            match inputs.get(in_key.as_str()) {
                                Some(i) => (i.state, i.detail.as_str()),
                                None => ("waiting", "Starting"),
                            }
                        }
                    }
                };
                put(&mut st.id, &t.id);
                st.clip = mixer.playing(&t.id);
                if st.clip.is_some() && state == "off" {
                    put(&mut st.detail, "Playing a clip");
                    st.state = "live";
                } else if mixer.chain_missing(&t.id, &t.effects) {
                    st.detail = format!("No effects chain called \"{}\", playing without effects", t.effects.trim());
                    st.state = state;
                } else {
                    put(&mut st.detail, detail);
                    st.state = state;
                }
                st.peak = mixer.take_peak(&t.id);
                st.loud = mixer.loud(&t.id);
                strip_fx(&mut mixer, &t.id, &t.effects, &mut st.fx);
                put_comp(st, &mixer, &t.id);
                st.rec = takes.get(&t.id).map(|k| k.frames as f64 / rate as f64);
                st.perf = mixer.perf_of(&t.id);
            }
            for r in &s.returns {
                let st = &mut l.strips[at];
                at += 1;
                let (state, detail) = match dest(&r.to) {
                    Some(Dest::Device(d)) => {
                        out_key.clear();
                        push_lower(d, &mut out_key);
                        find_output(&outputs, &out_key, d).map(|o| (o.state, o.detail.as_str())).unwrap_or(("waiting", ""))
                    }
                    _ => ("live", ""),
                };
                put(&mut st.id, &r.id);
                st.state = state;
                put(&mut st.detail, detail);
                st.clip = None;
                st.peak = mixer.take_peak(&r.id);
                st.loud = mixer.loud(&r.id);
                strip_fx(&mut mixer, &r.id, &r.effects, &mut st.fx);
                put_comp(st, &mixer, &r.id);
                st.rec = takes.get(&r.id).map(|k| k.frames as f64 / rate as f64);
                st.perf = mixer.perf_of(&r.id);
            }
            for g in &s.groups {
                let st = &mut l.strips[at];
                at += 1;
                let (state, detail) = match dest(&g.to) {
                    Some(Dest::Device(d)) => {
                        out_key.clear();
                        push_lower(d, &mut out_key);
                        find_output(&outputs, &out_key, d).map(|o| (o.state, o.detail.as_str())).unwrap_or(("waiting", ""))
                    }
                    _ => ("live", ""),
                };
                put(&mut st.id, &g.id);
                st.state = state;
                put(&mut st.detail, detail);
                st.clip = None;
                st.peak = mixer.take_peak(&g.id);
                st.loud = mixer.loud(&g.id);
                strip_fx(&mut mixer, &g.id, &g.effects, &mut st.fx);
                put_comp(st, &mixer, &g.id);
                st.rec = takes.get(&g.id).map(|k| k.frames as f64 / rate as f64);
                st.perf = mixer.perf_of(&g.id);
            }
            let st = &mut l.strips[at];
            let (state, detail) = if s.master.to.trim().is_empty() {
                ("off", "Plays nowhere")
            } else {
                outputs.get(&master_key).map(|o| (o.state, o.detail.as_str())).unwrap_or(("waiting", ""))
            };
            put(&mut st.id, MASTER);
            st.state = state;
            put(&mut st.detail, detail);
            st.clip = None;
            st.peak = mixer.take_peak(MASTER);
            st.loud = mixer.loud(MASTER);
            strip_fx(&mut mixer, MASTER, &s.master.effects, &mut st.fx);
            put_comp(st, &mixer, MASTER);
            st.rec = takes.get(MASTER).map(|k| k.frames as f64 / rate as f64);
            st.perf = mixer.perf_of(MASTER);

            // Inputs first, then outputs, each by name.
            l.ports.resize_with(inputs.len() + outputs.len(), PortLive::default);
            let (ins, outs) = l.ports.split_at_mut(inputs.len());
            for (p, i) in ins.iter_mut().zip(inputs.values()) {
                put(&mut p.name, i.spec.name());
                put(&mut p.device, &i.endpoint);
                p.dir = "in";
                p.state = i.state;
                put(&mut p.detail, &i.detail);
                p.rate = i.rate;
                p.channels = i.ch as u16;
            }
            ins.sort_unstable_by(|a, b| a.name.cmp(&b.name));
            for (p, o) in outs.iter_mut().zip(outputs.values()) {
                put(&mut p.name, &o.want);
                put(&mut p.device, &o.name);
                p.dir = "out";
                p.state = o.state;
                put(&mut p.detail, &o.detail);
                p.rate = o.render.as_ref().map(|r| r.rate()).unwrap_or(0);
                p.channels = o.render.as_ref().map(|r| r.channels()).unwrap_or(0);
            }
            outs.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        }
        if unsent {
            if let Ok(mut live) = ctl.live.try_lock() {
                std::mem::swap(&mut *live, &mut back);
                unsent = false;
            }
        }
        g.worst_pass_ms = g.worst_pass_ms.max(now.elapsed().as_secs_f32() * 1000.0);
        #[cfg(test)]
        bench::pass(now);
        // Timed only when a block woke us: a wait that ran out is the driver
        // being late, which `driver_late` counts, not the mix starting late.
        if clock_block.is_some() {
            if !asio::wait_block(10) {
                continue;
            }
            if let Some(d) = asio::since_block() {
                let ms = d.as_secs_f32() * 1000.0;
                g.worst_start_ms = g.worst_start_ms.max(ms);
                if ms > LATE_START_MS {
                    g.late_starts += 1;
                }
            }
        } else {
            use windows::Win32::Foundation::{HANDLE, WAIT_FAILED};
            use windows::Win32::System::Threading::WaitForMultipleObjects;
            let mut events = [HANDLE::default(); 32]; // the pacing device, other event outputs and inputs (Windows allows 64)
            let render = clock_key.as_ref().and_then(|k| outputs.get(k)).and_then(|o| o.render.as_ref())
                .and_then(Ren::event_output).and_then(Render::event_handle);
            let mut n = 0;
            if let Some(h) = render {
                events[n] = h;
                n += 1;
            }
            for (key, output) in &outputs {
                if clock_key.as_ref() != Some(key) {
                    if let Some(h) = output.render.as_ref().and_then(Ren::event_output).and_then(Render::event_handle) {
                        if n == events.len() { break; }
                        events[n] = h;
                        n += 1;
                    }
                }
            }
            for i in inputs.values() {
                if let Some(Cap::Wasapi(c)) = &i.cap {
                    if let Some(h) = c.event_handle() {
                        if n == events.len() { break; }
                        events[n] = h;
                        n += 1;
                    }
                }
            }
            if n == 0 || unsafe { WaitForMultipleObjects(&events[..n], false, if render.is_some() { 12 } else { 2 }) } == WAIT_FAILED {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    };
    unsafe {
        windows::Win32::Media::timeEndPeriod(1);
        if let Some(h) = mmcss {
            let _ = windows::Win32::System::Threading::AvRevertMmThreadCharacteristics(h);
        }
    }
    // The mixer is stopping: rescue every instrument that may hold a note.
    for t in s.tracks.iter().filter(|t| t.is_midi()) {
        if let Some(c) = mixer.chains.get_mut(&t.id) {
            c.feed_midi(bank, &crate::miditrack::all_notes_off_events());
        }
    }
    let done: Vec<Take> = takes.drain().map(|(_, t)| t).collect();
    for t in done {
        finish_take(t);
    }
    for o in outputs.values_mut() {
        o.close();
    }
    for i in inputs.values_mut() {
        i.close();
    }
    if let Ok(mut g) = ctl.live.lock() {
        for st in g.strips.iter_mut() {
            st.peak = [0.0, 0.0];
            st.loud = etcher_fx::measure::QUIET;
        }
        g.recording = false;
    }
    result
}

/// Command-line run: play the session here for `seconds` (0 = until killed).
pub fn run_cli(s: Session, bank: &Bank, seconds: u64) -> Result<(), String> {
    let ctl = Ctl::new(recordings_dir());
    std::thread::scope(|sc| {
        if seconds > 0 {
            let stop = &ctl.stop;
            sc.spawn(move || {
                std::thread::sleep(Duration::from_secs(seconds));
                stop.store(true, Ordering::Relaxed);
            });
        }
        let r = run_until(s, &ctl, bank);
        if let Ok(l) = ctl.live.lock() {
            for p in &l.ports {
                println!("{} {:<5} {} {}", p.dir, p.state, router::short(&p.name), p.detail);
            }
        }
        r
    })
}

#[path = "session_open.rs"]
mod open;

#[cfg(test)]
#[path = "session_bench.rs"]
pub(crate) mod bench;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::{Channel, Mix, MixSend, RouteSpec};

    fn dev(d: &str) -> SourceSpec {
        SourceSpec::Device { device: d.into() }
    }

    fn track(id: &str, to: &str) -> Track {
        Track {
            id: id.into(),
            name: id.to_uppercase(),
            width: 0,
            kind: audio(),
            midi_from: String::new(),
            midi_channel: 0,
            color: String::new(),
            icon: String::new(),
            from: Some(dev(id)),
            input: String::new(),
            mic: None,
            monitor: true,
            effects: String::new(),
            volume: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
            group: String::new(),
            delay_ms: 0.0,
            low_delay: false,
            arm: false,
            to: to.into(),
            sends: BTreeMap::new(),
            clips: Vec::new(),
            arr: Vec::new(),
            auto_vol: Vec::new(),
            auto_pan: Vec::new(),
        }
    }

    fn ret(id: &str, to: &str) -> Return {
        Return { id: id.into(), name: id.to_uppercase(), color: String::new(), icon: String::new(), effects: String::new(), volume: 1.0, pan: 0.0, mute: false, solo: false, group: String::new(), delay_ms: 0.0, low_delay: false, arm: false, to: to.into(), width: 0 }
    }

    fn grp(id: &str, to: &str) -> Group {
        Group { id: id.into(), name: id.to_uppercase(), width: 0, color: String::new(), icon: String::new(), effects: String::new(), volume: 1.0, pan: 0.0, mute: false, solo: false, delay_ms: 0.0, arm: false, collapsed: false, to: to.into() }
    }

    fn live_like() -> RouterCfg {
        let mut sends = BTreeMap::new();
        sends.insert("mxchat".to_string(), MixSend { level: 0.0, on: true, pan: 0.0 });
        sends.insert("mxphones".to_string(), MixSend { level: 1.0, on: true, pan: 0.0 });
        RouterCfg {
            routes: vec![
                RouteSpec { label: String::new(), from: dev("Loopback 1 L/R (2- Quantum ES 2)"), to: "Main/Virtual 1 L/R (2- Quantum ES 2)".into(), gain: 0.0, enabled: true, effects: "Fun rack".into(), input: String::new(), pan: 0.0 },
                RouteSpec { label: String::new(), from: SourceSpec::Process { process: "yapfast.exe".into() }, to: "Main/Virtual 1 L/R (2- Quantum ES 2)".into(), gain: 1.0, enabled: false, effects: String::new(), input: String::new(), pan: 0.0 },
                RouteSpec { label: "Game to Headphones".into(), from: SourceSpec::Process { process: "GTA5_Enhanced.exe".into() }, to: "Virtual 2 L/R (2- Quantum ES 2)".into(), gain: 1.0, enabled: true, effects: String::new(), input: String::new(), pan: 0.0 },
            ],
            channels: vec![Channel {
                id: "chmic".into(),
                name: "Mic".into(),
                icon: "mic".into(),
                color: "blue".into(),
                from: dev("Inst/Mic/Line 1/2 (2- Quantum ES 2)"),
                input: "left".into(),
                effects: "Mic (Ableton)".into(),
                level: 1.0,
                muted: false,
                sends,
            }],
            mixes: vec![
                Mix { id: "mxchat".into(), name: "Voice chat".into(), icon: "chat".into(), color: "mauve".into(), to: "Main/Virtual 1 L/R (2- Quantum ES 2)".into(), level: 1.0, muted: false, effects: String::new() },
                Mix { id: "mxphones".into(), name: "Headphones".into(), icon: "headphones".into(), color: "blue".into(), to: "Virtual 2 L/R (2- Quantum ES 2)".into(), level: 1.0, muted: false, effects: "HD 650 return (Ableton)".into() },
            ],
        }
    }

    #[test]
    fn old_sessions_load_without_an_empty_routing_graph() {
        let s: Session = serde_json::from_str(r#"{"version":2,"tracks":[],"returns":[],"master":{"to":"default"}}"#).unwrap();
        assert!(s.routing.is_empty());
        assert!(!serde_json::to_string(&s).unwrap().contains("routing"));
    }

    #[test]
    fn newer_session_versions_are_refused() {
        let mut s = Session::default();
        s.version = 3;
        assert!(s.check().unwrap_err().contains("newer Etcher"));
        s.version = 99;
        assert!(s.check().unwrap_err().contains("newer Etcher"));
        s.version = 2;
        s.check().unwrap();
        // A missing version is the oldest accepted shape.
        let old: Session = serde_json::from_str(r#"{"tracks":[],"returns":[],"master":{"to":"default"}}"#).unwrap();
        old.check().unwrap();
        // Refused at load too, with the file left untouched for the caller.
        let dir = std::env::temp_dir().join(format!("etcher-session-version-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("session.json");
        std::fs::write(&p, r#"{"version":3,"tracks":[],"returns":[],"master":{"to":"default"}}"#).unwrap();
        let e = load_or_migrate(&p, "routes.json").unwrap_err();
        assert!(e.contains("newer Etcher"), "{e}");
        assert!(p.exists(), "a refused set is left for the caller to keep aside");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_session_is_never_written_over() {
        let dir = std::env::temp_dir().join(format!("etcher-session-held-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // A folder where the file should be: there, but not readable as one.
        let p = dir.join("session.json");
        std::fs::create_dir_all(&p).unwrap();
        assert!(load_or_migrate(&p, "routes.json").unwrap_err().contains("couldn't read"));
        assert!(p.is_dir(), "left alone");
        let q = dir.join("held.json");
        std::fs::write(&q, "mine").unwrap();
        hold(&q);
        assert!(save(&q, &Session::default()).is_err());
        assert_eq!(std::fs::read_to_string(&q).unwrap(), "mine");
        save(&dir.join("other.json"), &Session::default()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_session_keeps_its_good_parts() {
        let raw = r#"{"version":2,
            "tracks":[
                {"id":"mic","name":"Mic","group":"gone","sends":{"hall":{"level":0.5},"lost":{"level":1.0}}},
                {"id":"bad","name":"Bad","volume":"loud"},
                {"id":"mic","name":"Twin"}],
            "returns":[{"id":"hall","name":"Hall","to":"master"},{"id":"r2","name":"Far","to":"nowhere at all"}],
            "master":{"to":"device:Phones","volume":99.0}}"#;
        let (s, lost) = salvage(raw).unwrap();
        s.check().unwrap();
        assert_eq!(s.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Mic"]);
        assert_eq!(s.tracks[0].sends.keys().collect::<Vec<_>>(), ["hall"]);
        assert!(s.tracks[0].group.is_empty());
        assert_eq!(s.returns.len(), 1);
        assert_eq!((s.master.to.as_str(), s.master.volume), ("device:Phones", 1.0));
        for want in ["Bad", "Twin", "Far", "Main", "send"] {
            assert!(lost.iter().any(|l| l.contains(want)), "{want} is named: {lost:?}");
        }
        assert!(salvage("not json").is_none());
        assert!(salvage("{}").is_none());
        assert!(salvage(r#"{"version":3,"tracks":[{"id":"a","name":"A"}]}"#).is_none());
    }

    #[test]
    fn a_rate_change_ends_the_take_at_its_own_rate() {
        let dir = std::env::temp_dir().join(format!("etcher-split-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.wav");
        let t = start_take(p.clone(), 44_100).unwrap();
        t.tx.as_ref().unwrap().send(vec![0.25; 200]).unwrap();
        let mut takes = HashMap::from([("a".to_string(), t)]);
        assert!(!split_takes(&mut takes, 44_100));
        assert_eq!(takes.len(), 1);
        assert!(split_takes(&mut takes, 48_000));
        assert!(takes.is_empty());
        let bytes = std::fs::read(&p).unwrap();
        let fmt = bytes.windows(4).position(|w| w == b"fmt ").unwrap();
        assert_eq!(u32::from_le_bytes(bytes[fmt + 12..fmt + 16].try_into().unwrap()), 44_100);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrates_the_live_setup() {
        let s = migrate(&live_like());
        s.check().unwrap();
        assert_eq!(s.master.to, "Virtual 2 L/R (2- Quantum ES 2)");
        assert_eq!(s.master.effects, "HD 650 return (Ableton)");
        assert_eq!(s.returns.len(), 1);
        assert_eq!(s.returns[0].to, "device:Main/Virtual 1 L/R (2- Quantum ES 2)");
        let mic = &s.tracks[0];
        assert_eq!((mic.name.as_str(), mic.to.as_str(), mic.input.as_str()), ("Mic", "master", "left"));
        assert_eq!(mic.sends["mxchat"].level, 0.0);
        let fun = &s.tracks[1];
        assert_eq!(fun.to, "none");
        assert_eq!(fun.sends["mxchat"].level, 0.0);
        assert!(s.tracks[2].mute, "a switched-off route comes back muted");
        let game = s.tracks.iter().find(|t| t.name == "Game to Headphones").unwrap();
        assert_eq!(game.to, "master");
        // Saved and read back the same.
        let back: Session = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn checks_catch_bad_sessions() {
        let mut s = Session::default();
        s.tracks.push(track("a", "master"));
        s.check().unwrap();
        s.tracks[0].sends.insert("ghost".into(), Send { level: 1.0, pre: false, off: false });
        assert!(s.check().is_err());
        s.tracks[0].sends.clear();
        s.tracks[0].input = "9/11".into();
        assert!(s.check().is_err());
        s.tracks[0].input = "3/4".into();
        s.tracks[0].to = "somewhere".into();
        assert!(s.check().is_err());
        s.tracks[0].to = "device:Speakers".into();
        s.check().unwrap();
        s.tracks.push(track("a", "master"));
        assert!(s.check().is_err(), "ids must be unique");
    }

    #[test]
    fn set_changes_one_strip_by_name() {
        let mut s = Session::default();
        s.returns.push(ret("r1", "device:Cable"));
        s.tracks.push(track("mic", "master"));
        let ch = serde_json::json!({"volume": 0.5, "mute": true, "sends": {"R1": {"level": 0.8, "pre": true}}});
        s.set("MIC", ch.as_object().unwrap()).unwrap();
        let t = &s.tracks[0];
        assert_eq!((t.volume, t.mute), (0.5, true));
        assert_eq!(t.sends["r1"], Send { level: 0.8, pre: true, off: false });
        let bad = serde_json::json!({"volume": 9});
        assert!(s.set("mic", bad.as_object().unwrap()).is_err());
        assert_eq!(s.tracks[0].volume, 0.5, "a refused change leaves it as it was");
        let unknown = serde_json::json!({"volum": 0.5});
        assert!(s.set("mic", unknown.as_object().unwrap()).is_err(), "a misspelled key fails loudly");
        assert_eq!(s.tracks[0].volume, 0.5, "a refused change leaves it as it was");
        let m = serde_json::json!({"volume": 0.25});
        assert_eq!(s.set("master", m.as_object().unwrap()).unwrap(), "master");
        assert_eq!(s.master.volume, 0.25);
    }

    #[test]
    fn patch_makes_sets_and_breaks_wires() {
        let mut s = Session::default();
        s.master.to = "Speakers".into();
        s.returns.push(ret("r1", "none"));
        s.tracks.push(track("mic", "none"));
        // A brand-new send, by return name.
        let v = s.patch("MIC", "R1", Some(0.5)).unwrap();
        assert_eq!(s.tracks[0].sends["r1"], Send { level: 0.5, pre: false, off: false });
        assert!(v["said"].as_str().unwrap().contains("-6.0 dB"));
        s.patch("mic", "r1", Some(1.0)).unwrap();
        assert_eq!(s.tracks[0].sends["r1"].level, 1.0);
        // A level push on a switched-off send leaves it switched off.
        s.tracks[0].sends.get_mut("r1").unwrap().off = true;
        s.patch("mic", "r1", Some(0.25)).unwrap();
        assert_eq!(s.tracks[0].sends["r1"].level, 0.25);
        assert!(s.tracks[0].sends["r1"].off, "a level push leaves a switched-off send off");
        s.patch("mic", "r1", None).unwrap();
        assert!(s.tracks[0].sends.is_empty());
        // A main output: the master's device goes through master, others direct.
        s.patch("mic", "device:Speakers", Some(0.7)).unwrap();
        assert_eq!((s.tracks[0].to.as_str(), s.tracks[0].volume), ("master", 0.7));
        let v = s.patch("mic", "device:Cable", Some(1.0)).unwrap();
        assert_eq!(s.tracks[0].to, "device:Cable");
        assert_eq!(v["replaced"], "Speakers", "a new output moves the old one");
        s.patch("r1", "device:Cable", Some(1.0)).unwrap();
        assert_eq!(s.returns[0].to, "device:Cable");
        // Breaking one that isn't there changes nothing; breaking the live one frees the strip.
        s.patch("mic", "device:Speakers", None).unwrap();
        assert_eq!(s.tracks[0].to, "device:Cable");
        s.patch("mic", "device:Cable", None).unwrap();
        s.patch("r1", "device:Cable", None).unwrap();
        assert_eq!((s.tracks[0].to.as_str(), s.returns[0].to.as_str()), ("none", "none"));
        // Refused: a return sending to a return, a ghost, a level out of range.
        assert!(s.patch("r1", "r1", Some(1.0)).is_err());
        assert!(s.patch("mic", "ghost", Some(1.0)).is_err());
        assert!(s.patch("mic", "r1", Some(5.0)).is_err());
        assert!(s.patch("master", "r1", Some(1.0)).is_err());
        assert!(s.tracks[0].sends.is_empty(), "a refused change leaves it as it was");
    }

    #[test]
    fn pan_law_is_unity_in_the_middle() {
        let (l, r) = pan_gains(0.0);
        assert!((l - 1.0).abs() < 1e-6 && (r - 1.0).abs() < 1e-6);
        let (l, r) = pan_gains(1.0);
        assert!(l.abs() < 1e-6 && (r - 1.0).abs() < 1e-6);
        let (l, r) = pan_gains(-1.0);
        assert!((l - 1.0).abs() < 1e-6 && r.abs() < 1e-6);
        let (l, r) = pan_gains(0.5);
        assert!((r - 1.0).abs() < 1e-6 && l < 1.0 && l > 0.0);
    }

    #[test]
    fn picks_inputs() {
        let src = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
        let mut out = [0.0; 4];
        to_stereo(&src, 4, pick("3/4").unwrap(), &mut out);
        assert_eq!(out, [3.0, 4.0, 7.0, 8.0]);
        to_stereo(&src, 4, pick("right").unwrap(), &mut out);
        assert_eq!(out, [2.0, 2.0, 6.0, 6.0]);
        to_stereo(&src[..2], 1, pick("").unwrap(), &mut out);
        assert_eq!(out, [1.0, 1.0, 2.0, 2.0]);
        let mut v = Vec::new();
        from_stereo(&[0.5, 1.0], 1, &mut v);
        assert_eq!(v, vec![0.75]);
        from_stereo(&[0.5, 1.0], 4, &mut v);
        assert_eq!(v, vec![0.5, 1.0, 0.0, 0.0]);
    }

    /// Run one block through a session with a constant 0.5 on every track.
    fn mix(s: &Session) -> (HashMap<String, Vec<f32>>, HashMap<String, Vec<f32>>) {
        mix_cue(s, "")
    }

    /// The same, with the private solo-listen (cue) output set to `cue`.
    fn mix_cue(s: &Session, cue: &str) -> (HashMap<String, Vec<f32>>, HashMap<String, Vec<f32>>) {
        let bank = Bank::new(fx::seed(), None);
        let mut m = Mixer::new(48_000);
        m.set_cue(cue);
        let raw = vec![0.5f32; 64];
        let mut outs: HashMap<String, Vec<f32>> = HashMap::new();
        let mut recs: HashMap<String, Vec<f32>> = HashMap::new();
        for _ in 0..3 {
            outs.clear();
            recs.clear();
            let mut src = |_: &Track| Some(Block { raw: &raw, ch: 2, mic: true });
            let mut out = |d: &str, b: &[f32]| {
                let e = outs.entry(d.to_string()).or_insert_with(|| vec![0.0; b.len()]);
                add(b, e);
            };
            let mut rec = |id: &str, b: &[f32]| {
                recs.insert(id.to_string(), b.to_vec());
            };
            m.tick(s, 32, &bank, &mut src, &mut out, &mut rec);
        }
        (outs, recs)
    }

    #[test]
    fn tracks_returns_and_master_route_like_ableton() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.returns.push(ret("chat", "device:Discord"));
        let mut mic = track("mic", "master");
        mic.sends.insert("chat".into(), Send { level: 1.0, pre: false, off: false });
        s.tracks.push(mic);
        let mut game = track("game", "none");
        game.sends.insert("chat".into(), Send { level: 0.5, pre: false, off: false });
        s.tracks.push(game);
        let (outs, _) = mix(&s);
        let last = |d: &str| *outs[d].last().unwrap();
        assert!((last("Phones") - 0.5).abs() < 1e-5, "only the mic reaches master");
        assert!((last("Discord") - 0.75).abs() < 1e-5, "mic at 1 plus game at 0.5 reach the chat return");

        s.tracks[0].volume = 0.0;
        let (outs, _) = mix(&s);
        assert!(outs["Phones"].last().unwrap().abs() < 1e-6);
        assert!((outs["Discord"].last().unwrap() - 0.25).abs() < 1e-5, "a post-fader send follows the fader");
        s.tracks[0].sends.get_mut("chat").unwrap().pre = true;
        let (outs, _) = mix(&s);
        assert!((outs["Discord"].last().unwrap() - 0.75).abs() < 1e-5, "a pre-fader send ignores it");
    }

    #[test]
    fn track_delay_holds_the_sound_back_and_zero_drops_the_line() {
        let mut lines = HashMap::new();
        // 1000 Hz, so 5 ms is 5 frames.
        let mut buf: Vec<f32> = (1..=16).map(|i| i as f32).collect();
        Delay::run(&mut lines, "a", 5.0, 1000, &mut buf);
        assert_eq!(&buf[..10], &[0.0; 10], "the first 5 frames are silence");
        assert_eq!(&buf[10..], &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], "then the input, 5 frames late");
        let mut more = vec![9.0f32; 4];
        Delay::run(&mut lines, "a", 5.0, 1000, &mut more);
        assert_eq!(more, vec![7.0, 8.0, 9.0, 10.0], "the line carries over between blocks");
        let mut dry = vec![3.0f32; 4];
        Delay::run(&mut lines, "a", 0.0, 1000, &mut dry);
        assert_eq!(dry, vec![3.0; 4]);
        assert!(lines.is_empty(), "a strip at 0 ms gives its line back");
        let mut s = Session::default();
        s.tracks.push(track("a", "master"));
        let mut ch = serde_json::Map::new();
        ch.insert("delay".into(), serde_json::json!(5000.0));
        s.set("a", &ch).unwrap();
        assert_eq!(s.tracks[0].delay_ms, DELAY_MAX_MS, "too long is held to the most");
    }

    #[test]
    fn prune_releases_dead_delay_rings_shrinks_kept_and_drops_dead_sends() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.tracks.push(track("a", "master"));
        s.returns.push(ret("r0", "master"));
        let mut m = Mixer::new(48_000);
        // One manual and one comp ring for a live strip, one each for a
        // strip that is already gone.
        for id in ["a", "gone"] {
            m.delays.insert(id.into(), Delay { ring: vec![0.0; 8], w: 0, ..Default::default() });
            m.pdc_delays.insert(id.into(), Delay { ring: vec![0.0; 8], w: 0, ..Default::default() });
        }
        m.kept.resize_with(4, Kept::default);
        let mut g = Glide::default();
        g.sends.insert("r0".into(), 0.5);
        g.sends.insert("gone-r".into(), 0.25);
        m.glides.insert("a".into(), g);
        m.glides.insert("gone".into(), Glide::default());
        m.prune(&s);
        assert!(m.delays.contains_key("a") && !m.delays.contains_key("gone"), "a deleted strip's manual delay ring is given back");
        assert!(m.pdc_delays.contains_key("a") && !m.pdc_delays.contains_key("gone"), "a deleted strip's comp ring is given back");
        assert_eq!(m.kept.len(), 1, "kept shrinks to the live track count");
        assert!(m.glides.contains_key("a") && !m.glides.contains_key("gone"), "a deleted strip's glide is given back");
        assert_eq!(m.glides["a"].sends.len(), 1, "sends to dead returns leave the surviving glide");
        assert!(m.glides["a"].sends.contains_key("r0"), "a live return's send glide stays");
    }

    #[test]
    fn master_comp_assignment_clears_a_reused_slots_stale_value() {
        // Slots are reused across publishes: after a deletion shifts the
        // indices, the master lands in a dead strip's slot. Its comp must
        // be assigned like every other strip's, never left stale.
        let mut m = Mixer::new(48_000);
        let mut st = StripLive { comp_ms: 12.5, ..Default::default() };
        put_comp(&mut st, &m, MASTER);
        assert_eq!(st.comp_ms, 0.0, "with compensation off, master reads no comp, not the dead strip's");
        m.set_pdc(true);
        m.pdc_comp.insert(MASTER.into(), 480);
        put_comp(&mut st, &m, MASTER);
        assert!((st.comp_ms - 10.0).abs() < 1e-4, "with compensation on, master reads its own comp: {}", st.comp_ms);
    }

    #[test]
    fn delay_ms_keeps_a_primed_wasapi_input_out_of_the_asio_cushion() {
        // 48 kHz. A primed Windows input holds 720 frames (15 ms) forever;
        // the ASIO clock input holds none, and 512 frames (two 256-frame
        // blocks) sit queued ahead of the clock device.
        let inputs = [(false, 720usize), (true, 0usize)];
        let (delay, in_wait, out_ahead) = delay_ms_parts(inputs, true, 512, 0, 48_000);
        assert!((in_wait - 15.0).abs() < 1e-4, "the primed Windows input is reported on its own: {in_wait}");
        assert!((out_ahead - 512.0 * 1000.0 / 48_000.0).abs() < 1e-4, "the clock backlog is the cushion: {out_ahead}");
        assert!((delay - out_ahead).abs() < 1e-4, "delay_ms shows the cushion alone, prime excluded: {delay}");
        // The compensation target still counts, on top of the ASIO input.
        let (with_pdc, _, _) = delay_ms_parts([(false, 720usize), (true, 256)], true, 512, 481, 48_000);
        let want = (256.0 + 512.0 + 481.0) * 1000.0 / 48_000.0;
        assert!((with_pdc - want).abs() < 1e-3, "clock input + backlog + target: {with_pdc} want {want}");
        // Without an ASIO clock every input is device-paced, so the
        // longest wait is the delay's input term again.
        let (device, _, _) = delay_ms_parts([(false, 720usize)], false, 512, 0, 48_000);
        assert!((device - (720.0 + 512.0) * 1000.0 / 48_000.0).abs() < 1e-3, "a device-paced mix counts its inputs: {device}");
    }

    #[test]
    fn solo_mute_monitor_and_recording() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.tracks.push(track("a", "master"));
        s.tracks.push(track("b", "master"));
        s.tracks[1].solo = true;
        let (outs, _) = mix(&s);
        assert!((outs["Phones"].last().unwrap() - 0.5).abs() < 1e-5, "solo leaves only b");
        s.tracks[1].solo = false;
        s.tracks[1].mute = true;
        s.tracks[0].monitor = false;
        s.tracks[0].arm = true;
        let (outs, recs) = mix(&s);
        assert!(outs["Phones"].last().unwrap().abs() < 1e-6, "monitor off and mute are silent");
        assert!((recs["a"].last().unwrap() - 0.5).abs() < 1e-6, "monitor off still records");
    }

    #[test]
    fn cue_solo_hears_private_main_keeps_playing() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.tracks.push(track("a", "master"));
        s.tracks.push(track("b", "master"));
        s.tracks[1].solo = true;
        let (outs, _) = mix_cue(&s, "CuePhones");
        assert!((outs["Phones"].last().unwrap() - 1.0).abs() < 1e-5, "the main mix keeps both tracks");
        assert!((outs["CuePhones"].last().unwrap() - 0.5).abs() < 1e-5, "cue hears only the soloed track");
    }

    /// Three blocks of a constant 0.5 with a preview set, like `mix_cue`.
    fn mix_preview(s: &Session, cue: &str, p: Option<PreviewReq>) -> HashMap<String, Vec<f32>> {
        let bank = Bank::new(fx::seed(), None);
        let mut m = Mixer::new(48_000);
        m.set_cue(cue);
        m.set_preview(p);
        let raw = vec![0.5f32; 9600];
        let mut outs: HashMap<String, Vec<f32>> = HashMap::new();
        for _ in 0..3 {
            outs.clear();
            let mut src = |_: &Track| Some(Block { raw: &raw, ch: 2, mic: true });
            let mut out = |d: &str, b: &[f32]| {
                let e = outs.entry(d.to_string()).or_insert_with(|| vec![0.0; b.len()]);
                add(b, e);
            };
            m.tick(s, 4800, &bank, &mut src, &mut out, &mut |_, _| {});
        }
        outs
    }

    fn utility(strip: &str, gain: f32) -> Option<PreviewReq> {
        let fx = fx::EffectCfg { kind: "volume".into(), on: true, params: [("gain".to_string(), gain)].into(), ..Default::default() };
        Some(PreviewReq { strip: strip.into(), fx })
    }

    #[test]
    fn preview_plays_only_to_cue_and_main_is_untouched() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.returns.push(ret("chat", "device:Discord"));
        let mut a = track("a", "master");
        a.sends.insert("chat".into(), Send { level: 1.0, pre: false, off: false });
        s.tracks.push(a);
        s.tracks.push(track("b", "master"));
        let before = s.clone();
        let plain = mix_preview(&s, "Cue", None);
        let quiet = mix_preview(&s, "Cue", utility("a", -60.0));
        let as_is = mix_preview(&s, "Cue", utility("a", 0.0));
        for o in [&quiet, &as_is] {
            assert_eq!(o["Phones"], plain["Phones"], "the main mix is bit for bit the same");
            assert_eq!(o["Discord"], plain["Discord"], "so is a return");
        }
        assert!(plain["Cue"].iter().all(|x| *x == 0.0));
        assert!((as_is["Cue"].last().unwrap() - 0.5).abs() < 1e-3, "the track is heard through the effect without a solo");
        assert!(quiet["Cue"].last().unwrap().abs() < 1e-2, "and the effect really runs");
        assert!(s == before, "a preview never edits the session");
    }

    #[test]
    fn preview_replaces_the_dry_solo_of_its_own_strip_only() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.tracks.push(track("a", "master"));
        s.tracks.push(track("b", "master"));
        s.tracks[0].solo = true;
        let cue = |s: &Session, p| *mix_preview(s, "Cue", p)["Cue"].last().unwrap();
        assert!(cue(&s, utility("a", -60.0)).abs() < 1e-2, "no dry copy under the preview");
        assert!((cue(&s, utility("b", -60.0)) - 0.5).abs() < 1e-2, "another soloed strip still plays dry");
        assert!(cue(&s, utility(MASTER, -60.0)).abs() < 1e-2, "Main already carries the soloed strip");
        assert!((cue(&s, utility(MASTER, 0.0)) - 1.0).abs() < 1e-2, "Main is heard once, not twice");
    }

    #[test]
    fn preview_is_silent_without_cue_and_goes_with_its_strip() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.tracks.push(track("a", "master"));
        s.tracks.push(track("b", "master"));
        assert_eq!(mix_preview(&s, "", utility("a", 0.0)), mix_preview(&s, "", None), "no cue output, no preview anywhere");
        let mut m = Mixer::new(48_000);
        m.set_preview(utility("b", 0.0));
        m.prune(&s);
        assert!(m.preview.is_some());
        m.set_rate(44_100);
        assert!(m.preview.is_some(), "a rate change rebuilds it");
        s.tracks.pop();
        m.prune(&s);
        assert!(m.preview.is_none(), "deleting the strip ends its preview");
    }

    #[test]
    fn cue_off_is_today_solo() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.tracks.push(track("a", "master"));
        s.tracks.push(track("b", "master"));
        s.tracks[1].solo = true;
        let (outs, _) = mix_cue(&s, "");
        assert!((outs["Phones"].last().unwrap() - 0.5).abs() < 1e-5, "with cue off, solo leaves only b");
        assert!(!outs.contains_key("CuePhones"), "no cue output is opened");
    }

    #[test]
    fn cue_respects_mute_monitor_and_sends() {
        // Sends keep flowing under a cue solo: both tracks reach the chat
        // return, and both stay in the main mix, while cue hears the solo.
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.returns.push(ret("chat", "device:Discord"));
        let mut a = track("a", "master");
        a.solo = true;
        a.sends.insert("chat".into(), Send { level: 1.0, pre: false, off: false });
        s.tracks.push(a);
        let mut b = track("b", "master");
        b.sends.insert("chat".into(), Send { level: 1.0, pre: false, off: false });
        s.tracks.push(b);
        let (outs, _) = mix_cue(&s, "CuePhones");
        assert!((outs["Phones"].last().unwrap() - 1.0).abs() < 1e-5, "the main mix keeps going");
        assert!((outs["Discord"].last().unwrap() - 1.0).abs() < 1e-5, "sends still flow while cue-soloed");
        assert!((outs["CuePhones"].last().unwrap() - 0.5).abs() < 1e-5, "cue hears only the soloed track");

        // A soloed track that is muted, or not monitored, stays silent in cue.
        s.tracks[0].mute = true;
        let (outs, _) = mix_cue(&s, "CuePhones");
        assert!(outs["CuePhones"].last().unwrap().abs() < 1e-6, "a muted solo is silent in cue");
        s.tracks[0].mute = false;
        s.tracks[0].monitor = false;
        let (outs, _) = mix_cue(&s, "CuePhones");
        assert!(outs["CuePhones"].last().unwrap().abs() < 1e-6, "monitor off stays silent in cue");
    }

    #[test]
    fn cue_return_solo_copies_return() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        let mut chat = ret("chat", "device:Discord");
        chat.solo = true;
        s.returns.push(chat);
        s.returns.push(ret("verb", "device:Verb"));
        let mut a = track("a", "master");
        a.sends.insert("chat".into(), Send { level: 1.0, pre: false, off: false });
        a.sends.insert("verb".into(), Send { level: 1.0, pre: false, off: false });
        s.tracks.push(a);
        let (outs, _) = mix_cue(&s, "CuePhones");
        assert!((outs["Discord"].last().unwrap() - 0.5).abs() < 1e-5, "the soloed return still plays to its own output");
        assert!((outs["CuePhones"].last().unwrap() - 0.5).abs() < 1e-5, "cue copies the soloed return");
        assert!((outs["Verb"].last().unwrap() - 0.5).abs() < 1e-5, "an unsoloed return keeps playing under cue");
    }

    #[test]
    fn cue_blocked_when_device_in_use() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.tracks.push(track("a", "device:GameOut"));
        s.returns.push(ret("chat", "device:Discord"));
        assert!(cue_blocked(&s, "Phones"), "the master device is blocked");
        assert!(cue_blocked(&s, "phones"), "case does not matter");
        assert!(cue_blocked(&s, "discord"), "a return's device is blocked");
        assert!(cue_blocked(&s, "device:Discord"), "the device: prefix is stripped");
        assert!(cue_blocked(&s, "DEVICE:GAMEOUT"), "a track's device is blocked in any case");
        assert!(!cue_blocked(&s, "CuePhones"), "a free pair is allowed");
        assert!(!cue_blocked(&s, ""), "off is not blocked, it is off");
        assert!(!cue_blocked(&s, "default"), "unresolved, \"default\" only matches \"default\" as written (the mix thread resolves it, below)");
        s.master.to = "default".into();
        assert!(cue_blocked(&s, "default"), "the Windows default is blocked once the master uses it");
    }

    #[test]
    fn cue_blocked_resolves_default_and_routing_graph_outputs() {
        use crate::routing_graph::{Crosspoint, Port, RoutingGraph};
        let mut s = Session::default();
        s.master.to = "Speakers (Realtek)".into();
        // Cue on "default" with the master on the default device's real
        // name: resolved, both are the same endpoint, so cue is blocked.
        assert!(cue_blocked_for(&s, "default", Some("Speakers (Realtek)"), &[]), "cue=default blocks when the master is the default device under its real name");
        assert!(!cue_blocked_for(&s, "default", Some("Other Phones"), &[]), "cue=default is free when the default device is a different one");
        // The other way round: the master says "default", cue names the
        // resolved endpoint.
        s.master.to = "default".into();
        assert!(cue_blocked_for(&s, "speakers (realtek)", Some("Speakers (Realtek)"), &[]), "cue on the real name blocks a master on \"default\"");
        // An already-open endpoint's real name counts too, when the
        // session names the device only in part.
        s.master.to = "Speakers".into();
        assert!(cue_blocked_for(&s, "default", Some("Speakers (Realtek)"), &["Speakers (Realtek)".into()]), "an open endpoint's real name blocks cue=default");
        // A routing-graph output device is in use even though no strip
        // plays into it: the cue bus sums onto it in `flush`.
        s.master.to = "Phones".into();
        s.routing = RoutingGraph {
            inputs: vec![Port { id: "a".into(), name: "Mic".into(), device: "Mic (Realtek)".into(), channels: 2 }],
            outputs: vec![Port { id: "b".into(), name: "Feed".into(), device: "GraphOut".into(), channels: 2 }],
            crosspoints: vec![Crosspoint { id: "x".into(), from: "a".into(), from_channel: 1, to: "b".into(), to_channel: 2, gain: 1.0, muted: false, phase_invert: false }],
        };
        assert!(cue_blocked(&s, "graphout"), "a routing-graph output device is blocked");
        assert!(cue_blocked(&s, "device:GraphOut"), "the device: prefix is stripped for graph outputs too");
        assert!(!cue_blocked(&s, "CuePhones"), "a free pair is still allowed beside the graph");
    }

    #[test]
    fn group_submix_fader_mute_and_send_independence() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.returns.push(ret("chat", "device:Discord"));
        s.groups.push(grp("g1", "master"));
        let mut a = track("a", "master");
        a.group = "g1".into();
        a.sends.insert("chat".into(), Send { level: 1.0, pre: false, off: false });
        s.tracks.push(a);
        let mut b = track("b", "master");
        b.group = "g1".into();
        s.tracks.push(b);
        s.check().unwrap();
        let (outs, _) = mix(&s);
        assert!((outs["Phones"].last().unwrap() - 1.0).abs() < 1e-5, "both members reach master through the group: {:?}", outs["Phones"].last());
        assert!((outs["Discord"].last().unwrap() - 0.5).abs() < 1e-5, "a's send reaches its return");
        s.groups[0].volume = 0.5;
        let (outs, _) = mix(&s);
        assert!((outs["Phones"].last().unwrap() - 0.5).abs() < 1e-5, "the group fader halves the submix");
        s.groups[0].mute = true;
        let (outs, _) = mix(&s);
        assert!(outs["Phones"].last().unwrap().abs() < 1e-6, "a muted group silences the submix");
        assert!((outs["Discord"].last().unwrap() - 0.5).abs() < 1e-5, "a member's send still reaches its return under a muted group");
    }

    #[test]
    fn group_solo_and_member_solo() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.groups.push(grp("g1", "master"));
        let mut a = track("a", "master");
        a.group = "g1".into();
        s.tracks.push(a);
        let mut b = track("b", "master");
        b.group = "g1".into();
        s.tracks.push(b);
        s.tracks.push(track("c", "master"));
        s.groups[0].solo = true;
        let (outs, _) = mix(&s);
        assert!((outs["Phones"].last().unwrap() - 1.0).abs() < 1e-5, "a soloed group hears only its members");
        // With a cue device up, the soloed group's members are in cue too,
        // and the main mix still hears only the group.
        let (outs, _) = mix_cue(&s, "CuePhones");
        assert!((outs["Phones"].last().unwrap() - 1.0).abs() < 1e-5, "cue on: group solo still leaves only the group in main");
        assert!((outs["CuePhones"].last().unwrap() - 1.0).abs() < 1e-5, "cue on: the soloed group's members reach cue");
        s.groups[0].solo = false;
        s.tracks[0].solo = true;
        let (outs, _) = mix(&s);
        assert!((outs["Phones"].last().unwrap() - 0.5).abs() < 1e-5, "a member solo hears only that member, through the group");
        let (outs, _) = mix_cue(&s, "CuePhones");
        assert!((outs["Phones"].last().unwrap() - 1.5).abs() < 1e-5, "cue on: a member solo leaves the main mix alone");
        assert!((outs["CuePhones"].last().unwrap() - 0.5).abs() < 1e-5, "cue on: cue hears the soloed member");
    }

    #[test]
    fn grouped_track_ignores_own_to() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.groups.push(grp("g1", "device:GroupOut"));
        let mut a = track("a", "device:OwnOut");
        a.group = "g1".into();
        s.tracks.push(a);
        s.check().unwrap();
        let (outs, _) = mix(&s);
        assert!(!outs.contains_key("OwnOut") || outs["OwnOut"].iter().all(|v| *v == 0.0), "the grouped track's own output stays silent");
        assert!((outs["GroupOut"].last().unwrap() - 0.5).abs() < 1e-5, "the group output hears it");
        assert!(outs["Phones"].last().unwrap().abs() < 1e-6, "master stays silent while the group plays to a device");
        assert!(s.outputs().contains(&"GroupOut".to_string()), "the group device opens");
        assert!(!s.outputs().contains(&"OwnOut".to_string()), "the grouped track's own device does not open");
        assert_eq!(s.users_of("GroupOut"), vec!["G1".to_string()], "the group strip uses its device");
    }

    #[test]
    fn groups_schema_checks_and_set() {
        // A version-2 set without groups loads, and saves without them.
        let s: Session = serde_json::from_str(r#"{"version":2,"tracks":[{"id":"a","name":"A"}],"returns":[],"master":{"to":"default"}}"#).unwrap();
        assert!(s.groups.is_empty() && s.tracks[0].group.is_empty());
        let j = serde_json::to_string(&s).unwrap();
        assert!(!j.contains("groups") && !j.contains("\"group\""), "empty groups stay out of the file: {j}");
        // Checks: a ghost group reference, a colliding id, a bad volume.
        let mut s = Session::default();
        s.groups.push(grp("g1", "master"));
        s.tracks.push(track("a", "master"));
        s.tracks[0].group = "ghost".into();
        assert!(s.check().is_err(), "a track in a group that isn't there fails");
        s.tracks[0].group = "g1".into();
        s.check().unwrap();
        s.groups.push(grp("a", "master"));
        assert!(s.check().is_err(), "a group id colliding with a track id fails");
        s.groups.pop();
        s.groups[0].volume = 9.0;
        assert!(s.check().is_err(), "a bad group volume fails");
        s.groups[0].volume = 1.0;
        // set(): by name and by id; sends and monitor refused on a group.
        assert_eq!(s.resolve("G1"), Some("g1".to_string()), "resolve finds a group by name");
        assert_eq!(s.name_of("g1"), Some("G1".to_string()));
        let ch = serde_json::json!({"volume": 0.5, "to": "device:Cable"});
        s.set("g1", ch.as_object().unwrap()).unwrap();
        assert_eq!((s.groups[0].volume, s.groups[0].to.as_str()), (0.5, "device:Cable"));
        let ch = serde_json::json!({"mute": true});
        s.set("G1", ch.as_object().unwrap()).unwrap();
        assert!(s.groups[0].mute, "set by name works");
        for bad in [serde_json::json!({"sends": {"r1": {"level": 1.0}}}), serde_json::json!({"monitor": true}), serde_json::json!({"from": {"device": "Mic"}})] {
            assert!(s.set("g1", bad.as_object().unwrap()).is_err(), "a group refuses {bad}");
        }
        // Joining a group by set(), and leaving it.
        let ch = serde_json::json!({"group": ""});
        s.set("a", ch.as_object().unwrap()).unwrap();
        assert!(s.tracks[0].group.is_empty());
        let ch = serde_json::json!({"group": "ghost"});
        assert!(s.set("a", ch.as_object().unwrap()).is_err(), "joining a group that isn't there fails");
        // The patchbay patches a group's output like a return's.
        s.patch("g1", "master", Some(1.0)).unwrap();
        assert_eq!(s.groups[0].to, "master");
    }

    #[test]
    fn group_create_is_one_undo_step() {
        let mut before = Session::default();
        before.tracks.push(track("a", "master"));
        before.tracks.push(track("b", "master"));
        let mut after = before.clone();
        after.groups.push(grp("g1", "master"));
        after.tracks[0].group = "g1".into();
        after.tracks[1].group = "g1".into();
        let mut h = crate::undo::History::default();
        h.session_changed(&before, &after);
        assert_eq!(h.counts(), (1, 0), "one group-create edit is one undo step");
        let step = h.take_undo().unwrap();
        assert_eq!(step.session.unwrap(), before, "undo brings back the ungrouped set whole");
    }

    #[test]
    fn group_patches_like_a_return_and_grouped_outputs_refuse() {
        let mut s = Session::default();
        s.master.to = "Speakers".into();
        s.groups.push(grp("g1", "master"));
        s.returns.push(ret("r1", "device:Cable"));
        let mut a = track("a", "master");
        a.group = "g1".into();
        let mut b = track("b", "device:Cable");
        b.group = "g1".into();
        s.tracks.push(a);
        s.tracks.push(track("x", "master"));
        s.tracks.push(b);
        s.check().unwrap();
        // A group patches to a device like a return, and says what it left.
        let v = s.patch("G1", "device:Cable", Some(0.5)).unwrap();
        assert_eq!((s.groups[0].to.as_str(), s.groups[0].volume), ("device:Cable", 0.5));
        assert_eq!(v["replaced"], "Speakers", "the group left the master's device");
        s.patch("g1", "device:Cable", None).unwrap();
        assert_eq!(s.groups[0].to, "none");
        // A grouped track's own output does nothing anyone hears, so it is refused.
        let e = s.patch("a", "device:Phones", Some(1.0)).unwrap_err();
        assert!(e.contains("plays through its group"), "{e}");
        assert!(s.patch("a", "master", Some(1.0)).is_err());
        assert!(s.patch("b", "device:Phones", Some(1.0)).is_err());
        assert_eq!(s.tracks[0].to, "master", "a refused patch leaves the strip as it was");
        // Its sends still patch, and a group sends nowhere.
        s.patch("a", "r1", Some(0.5)).unwrap();
        assert_eq!(s.tracks[0].sends["r1"].level, 0.5);
        assert!(s.patch("g1", "r1", Some(1.0)).is_err(), "a group can't send into a return");
        // A group as the destination is refused by id and by name, not as a typo.
        for to in ["g1", "G1"] {
            let e = s.patch("x", to, Some(1.0)).unwrap_err();
            assert!(e.contains(&format!("\"{to}\" is a group")), "{e}");
        }
    }

    #[test]
    fn move_group_moves_the_block_as_one() {
        let mut s = Session::default();
        s.groups.push(grp("g1", "master"));
        // Members a and b scattered either side of x and c.
        for (id, grp_id) in [("a", "g1"), ("x", ""), ("b", "g1"), ("c", "")] {
            let mut t = track(id, "master");
            t.group = grp_id.into();
            s.tracks.push(t);
        }
        s.check().unwrap();
        let ids = |s: &Session| s.tracks.iter().map(|t| t.id.clone()).collect::<Vec<String>>();
        // Scattered members are collected into one block at the index among
        // the non-members, and the move still passes check().
        assert_eq!(s.move_group("G1", 2).unwrap(), "g1");
        assert_eq!(ids(&s), ["x", "c", "a", "b"]);
        s.check().unwrap();
        assert_eq!(s.move_group("g1", 0).unwrap(), "g1");
        assert_eq!(ids(&s), ["a", "b", "x", "c"]);
        // An index past the end lands the block last.
        s.move_group("g1", 99).unwrap();
        assert_eq!(ids(&s), ["x", "c", "a", "b"]);
        // The whole block move is one undo step, like the create above.
        let before = s.clone();
        let mut after = s.clone();
        after.move_group("g1", 0).unwrap();
        let mut h = crate::undo::History::default();
        h.session_changed(&before, &after);
        assert_eq!(h.counts(), (1, 0), "one block move is one undo step");
        // Refused loudly, and a refusal changes nothing.
        let e = s.move_group("x", 0).unwrap_err();
        assert!(e.contains("is not a group"), "{e}");
        let e = s.move_group("master", 0).unwrap_err();
        assert!(e.contains("master stays"), "{e}");
        s.groups.push(grp("g2", "master"));
        let e = s.move_group("g2", 0).unwrap_err();
        assert!(e.contains("has no tracks"), "{e}");
        assert_eq!(ids(&s), ["x", "c", "a", "b"]);
    }

    /// A bank whose one chain squeezes hard whenever the "voice" strip is
    /// loud (post-fader), whatever the chain's own sound is doing.
    fn duck_bank() -> std::sync::Arc<Bank> {
        let mut comp = fx::EffectCfg::new("tube-compressor", true, "", &[("threshold", -20.0), ("ratio", 10.0), ("attack", 1.0), ("release", 50.0), ("warmth", 0.0), ("makeup", 0.0), ("mix", 100.0)]);
        comp.sc_src = "voice".into();
        Bank::new(fx::FxFile { chains: vec![fx::ChainCfg { name: "Duck".into(), about: String::new(), effects: vec![comp] }], presets: Vec::new(), active: String::new() }, None)
    }

    /// Twenty blocks of loud game (0.5) with the voice strip loud or silent,
    /// on the same mixer, so the compressor and taps carry over between calls.
    fn sc_run(m: &mut Mixer, s: &Session, bank: &Bank, voice_on: bool) -> HashMap<String, Vec<f32>> {
        let loud = vec![0.5f32; 960];
        let quiet = vec![0.0f32; 960];
        let mut outs: HashMap<String, Vec<f32>> = HashMap::new();
        for _ in 0..20 {
            outs.clear();
            let mut src = |t: &Track| Some(Block { raw: if t.id == "voice" && !voice_on { &quiet } else { &loud }, ch: 2, mic: false });
            let mut out = |d: &str, b: &[f32]| {
                let e = outs.entry(d.to_string()).or_insert_with(|| vec![0.0; b.len()]);
                add(b, e);
            };
            m.tick(s, 480, bank, &mut src, &mut out, &mut |_, _| {});
        }
        outs
    }

    #[test]
    fn sidechain_ducks_game_track_from_voice_post_fader() {
        let bank = duck_bank();
        let mut s = Session::default();
        s.master.to = "Phones".into();
        // Game first: its chain is queued before this block's voice tap
        // exists, so ducking proves the previous-block tap still works.
        let mut game = track("game", "device:GameOut");
        game.effects = "Duck".into();
        s.tracks.push(game);
        s.tracks.push(track("voice", "none"));
        let mut m = Mixer::new(48_000);
        let outs = sc_run(&mut m, &s, &bank, true);
        let ducked = *outs["GameOut"].last().unwrap();
        assert!(ducked.abs() < 0.25, "game ducks while the voice plays: {ducked}");
        let outs = sc_run(&mut m, &s, &bank, false);
        let clear = *outs["GameOut"].last().unwrap();
        assert!((clear - 0.5).abs() < 0.05, "game is back once the voice stops: {clear}");
    }

    #[test]
    fn sidechain_ducks_a_return_from_voice() {
        let bank = duck_bank();
        let mut s = Session::default();
        s.master.to = "Phones".into();
        let mut duckret = ret("duckret", "device:DuckOut");
        duckret.effects = "Duck".into();
        s.returns.push(duckret);
        let mut game = track("game", "none");
        game.sends.insert("duckret".into(), Send { level: 1.0, pre: false, off: false });
        s.tracks.push(game);
        s.tracks.push(track("voice", "none"));
        let mut m = Mixer::new(48_000);
        let outs = sc_run(&mut m, &s, &bank, true);
        let ducked = *outs["DuckOut"].last().unwrap();
        assert!(ducked.abs() < 0.25, "the return ducks while the voice plays: {ducked}");
        let outs = sc_run(&mut m, &s, &bank, false);
        let clear = *outs["DuckOut"].last().unwrap();
        assert!((clear - 0.5).abs() < 0.05, "the return is back once the voice stops: {clear}");
    }

    #[test]
    fn mic_mute_spares_the_rest() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.tracks.push(track("mic", "master"));
        let bank = Bank::new(fx::seed(), None);
        bank.muted.store(true, Ordering::Relaxed);
        let mut m = Mixer::new(48_000);
        let raw = vec![0.5f32; 64];
        let mut got = 0.0;
        for mic in [true, false] {
            let mut src = |_: &Track| Some(Block { raw: &raw, ch: 2, mic });
            let mut out = |_: &str, b: &[f32]| got = *b.last().unwrap();
            m.tick(&s, 32, &bank, &mut src, &mut out, &mut |_, _| {});
            if mic {
                assert!(got.abs() < 1e-6, "the mic goes silent");
            }
        }
        assert!(got > 0.0, "an app track keeps playing");
    }

    #[test]
    fn clips_play_on_empty_and_silent_tracks() {
        use crate::clips::{Audio, Cmd};
        let mut s = Session::default();
        s.master.to = "Phones".into();
        let mut sb = track("sb", "master");
        sb.from = None;
        s.tracks.push(sb);
        let mut quiet = track("q", "master");
        quiet.monitor = false;
        s.tracks.push(quiet);
        let bank = Bank::new(fx::seed(), None);
        let mut m = Mixer::new(48_000);
        let audio = std::sync::Arc::new(Audio { rate: 48_000, data: vec![0.25; 48_000 * 2] });
        let raw = vec![0.5f32; 960];
        let mut peak = 0f32;
        let mut run = |m: &mut Mixer, s: &Session| {
            peak = 0.0;
            let mut src = |t: &Track| t.from.as_ref().map(|_| Block { raw: &raw, ch: 2, mic: false });
            let mut out = |_: &str, b: &[f32]| peak = b.iter().fold(peak, |a, x| a.max(x.abs()));
            for _ in 0..4 {
                m.tick(s, 480, &bank, &mut src, &mut out, &mut |_, _| {});
            }
            peak
        };
        assert!(run(&mut m, &s) < 1e-6, "nothing plays before a clip fires");
        m.clip(Cmd::Press { track: "sb".into(), slot: 0, mode: "trigger".into(), looped: false, gain: 1.0, audio: audio.clone() });
        let p = run(&mut m, &s);
        assert!((p - 0.25).abs() < 0.01, "a clip plays on a track with no input, got {p}");
        assert_eq!(m.playing("sb").map(|c| c.slot), Some(0));
        m.clip(Cmd::StopAll);
        run(&mut m, &s);
        assert!(run(&mut m, &s) < 1e-6, "stop all goes quiet");
        m.clip(Cmd::Press { track: "q".into(), slot: 1, mode: "trigger".into(), looped: false, gain: 1.0, audio });
        let p = run(&mut m, &s);
        assert!((p - 0.25).abs() < 0.01, "monitor off plays the clip but not the input, got {p}");
    }

    #[test]
    fn clip_slots_round_trip_and_check() {
        let mut s = Session::default();
        let mut t = track("sb", "master");
        t.clips = vec![None, Some(crate::clips::Clip { name: "Horn".into(), file: "C:\\h.wav".into(), mode: "gate".into(), looped: true, gain: 0.5, pitch: -5.0, envelope: vec![crate::clips::EnvPoint { t: 0.0, v: 0.25 }, crate::clips::EnvPoint { t: 1.5, v: 1.0 }], ..Default::default() })];
        s.tracks.push(t);
        s.scenes.push(crate::clips::Scene { name: "Intro".into(), color: String::new() });
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains("\"loop\":true") && j.contains("\"clips\":[null,"));
        let back: Session = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
        assert!(s.check().is_ok());
        s.tracks[0].clips[1].as_mut().unwrap().mode = "hold".into();
        assert!(s.check().is_err());
        let plain = serde_json::to_string(&Session::default()).unwrap();
        assert!(!plain.contains("clips") && !plain.contains("scenes"), "old sessions stay the same shape");
    }

    #[test]
    fn spots_feedback() {
        let outs = vec!["Discord Input (VB-Audio Cable A)".to_string(), "Speakers (Realtek)".to_string()];
        assert!(loops_back("Speakers (Realtek)", true, &outs));
        assert!(loops_back("Discord Output (VB-Audio Cable A)", false, &outs));
        assert!(!loops_back("Media Output (VB-Audio Cable B)", false, &outs));
        assert!(!loops_back("Mic (Realtek)", false, &outs), "real hardware shares a name but is not a loop");
    }

    #[test]
    fn a_track_and_a_return_may_share_a_name() {
        let own = vec!["recording:Vocals (Etcher)".to_string()];
        assert!(!loops_back("Vocals (Etcher)", true, &own), "the track's playback device is not the return's");
        assert!(loops_back("Vocals (Etcher)", false, &own), "listening to the return's own device is a loop");
        assert!(loops_back("Vocals (Etcher)", true, &["vocals (etcher)".to_string()]), "a strip plays into the track's device");
    }

    #[test]
    fn a_tracks_own_device_is_heard_exactly_at_its_rate_and_converted_at_another() {
        use etcher_devhost::{ring, Kind};
        for (rate, block) in [(48_000, 480), (44_100, 441)] {
            let id = format!("test in {} {rate}", std::process::id());
            let made = Arc::new(ring::Ring::create(&id, Kind::Playback).unwrap());
            let mut i = Input::new(dev("etcher:x:from"));
            i.land(Ok((Cap::Own(own::Listen::open(&id).unwrap()), String::new(), true)), rate);
            let mut w = ring::Writer::new(made);
            w.start();
            w.write(&(0..2400).flat_map(|n| [n as f32 / 4800.0, 0.5]).collect::<Vec<_>>());
            w.stop();
            let (mut got, mut g) = (vec![], Glitches::default());
            for turn in 0..7 {
                i.take(block, Pace::Lockstep { window: 1 }, &mut g);
                assert_eq!(i.block.len(), block * 2);
                if turn == 0 {
                    assert!(i.waiting() < 2400);
                }
                got.extend_from_slice(&i.block);
            }
            for f in EDGE..2300 * block / 480 {
                let want = f as f32 / 4800.0 * 48_000.0 / rate as f32;
                let off = (got[f * 2] - want).abs().max((got[f * 2 + 1] - 0.5).abs());
                assert!(if rate == 48_000 { off == 0.0 } else { off < 0.02 }, "{rate}: frame {f} is {} not {want}", got[f * 2]);
            }
            assert!(got[got.len() - 200..].iter().all(|x| x.abs() < 1e-4), "silent after the end");
            assert_eq!(g.in_gaps, 0, "ending is not a gap");
        }
    }

    #[test]
    fn a_return_plays_into_its_own_device() {
        use etcher_devhost::{ring, Kind};
        let id = format!("test out {}", std::process::id());
        let made = Arc::new(ring::Ring::create(&id, Kind::Recording).unwrap());
        let mut r = ring::Reader::new(made.clone());
        let mut out = Output::new("device:etcher:x:to");
        out.land(Ok(("Stream".into(), Ren::Own(own::Feed::open(&id).unwrap()))), 48_000);
        let sound: Vec<f32> = (0..960).map(|n| n as f32).collect();
        out.bus = sound.clone();
        let keep = out.keep(10);
        assert!(out.flush(keep, false, false, &mut Glitches::default()));
        assert!(out.backlog().is_none(), "it never paces the mix");
        out.close();
        let mut heard = vec![0.0; 960];
        assert_eq!(r.fill(&mut heard), 480);
        assert_eq!(heard, sound);
    }

    #[test]
    fn spots_feedback_through_etchers_own_pair() {
        let outs = vec!["Etcher Feed 2 (Etcher Virtual Audio)".to_string(), "Speakers (Realtek)".to_string()];
        assert!(loops_back("Etcher Virtual Input 2 (Etcher Virtual Audio)", false, &outs));
        assert!(loops_back("device:Etcher Virtual Input 2", false, &outs));
        assert!(!loops_back("Etcher Virtual Input 3 (Etcher Virtual Audio)", false, &outs), "another slot is not a loop");
        assert!(!loops_back("Etcher Virtual Output 2 (Etcher Virtual Audio)", false, &outs), "apps play into Output; it is not Feed's other end");
        assert!(!loops_back("Mic (Realtek)", false, &[]), "nothing open, nothing to loop");
    }

    #[test]
    fn routing_table_uses_the_engines_own_keys() {
        use crate::routing_graph::{Crosspoint, Port, RoutingGraph};
        let mut s = Session::default();
        s.routing = RoutingGraph {
            inputs: vec![Port { id: "a".into(), name: "Mic".into(), device: "Mic (Realtek)".into(), channels: 2 }],
            outputs: vec![Port { id: "b".into(), name: "Feed".into(), device: "Etcher Feed 1".into(), channels: 2 }],
            crosspoints: vec![Crosspoint { id: "x".into(), from: "a".into(), from_channel: 1, to: "b".into(), to_channel: 2, gain: 2.0, muted: false, phase_invert: false }],
        };
        let t = routing_table(&s);
        assert_eq!(t.links.len(), 1);
        assert_eq!(t.links[0].in_key, source_key(&SourceSpec::Device { device: "Mic (Realtek)".into() }));
        assert_eq!(t.links[0].out_key, "etcher feed 1");
        assert!(t.feeds("etcher feed 1"));
    }

    #[test]
    fn output_keys_collapse_device_aliases() {
        assert_eq!(output_key("asio:VB-Matrix VASIO-32"), output_key("asio:VB-Matrix VASIO-32 1/2"));
        assert_eq!(output_key("Etcher Feed 1 (Etcher Virtual Audio)"), "etcher feed 1");
        assert_eq!(output_key("device:Etcher Virtual Input 3"), output_key("Etcher Virtual Input 3 (Etcher Virtual Audio)"));
    }

    #[test]
    fn input_primes_and_trims() {
        let mut i = Input::new(dev("x"));
        i.ch = 1;
        // Pretend it is open by giving it a queue; take() needs cap, so check the queue logic directly.
        i.queue.extend(std::iter::repeat(1.0).take(10));
        i.cap = None;
        i.take(4, Pace::Device { prime: 8, most: 20 }, &mut Glitches::default());
        assert!(i.block.iter().all(|x| *x == 0.0), "nothing plays from a closed source");
    }

    #[test]
    fn extra_block_is_kept_until_it_stays() {
        let (n, window) = (256, 12_000);
        let mut s = Surplus::default();
        // One late tick brings an extra block once, then it is gone: nothing dropped.
        assert_eq!(s.step(256, n, window), 0);
        assert_eq!(s.step(0, n, window), 0);
        assert_eq!(s.seen, 0, "a clean tick starts the count over");
        // A block that never goes away is dropped once the window has passed.
        let mut dropped = 0;
        let mut ticks = 0;
        while dropped == 0 {
            dropped = s.step(256, n, window);
            ticks += 1;
            assert!(ticks < 100);
        }
        assert_eq!(dropped, 256);
        assert_eq!(ticks, window.div_ceil(n), "about a quarter of a second");
        assert_eq!(s.seen, 0);
        // Only the part that never shrank is dropped.
        let mut s = Surplus::default();
        assert_eq!(s.step(512, n, 512), 0);
        assert_eq!(s.step(128, n, 512), 128);
    }

    #[test]
    fn cushion_grows_on_silence_and_comes_back_when_calm() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let b = 256;
        let mut c = Cushion::new(t0);
        assert_eq!(c.blocks, LOCKSTEP_BLOCKS);
        // Calm at two blocks: nothing to step back to.
        c.seen(b, b, at(1));
        assert_eq!(c.settle(at(600)), None);
        // One silent block: three blocks from now on.
        assert_eq!(c.silent(1, at(600)), Some(3));
        // On time (one block played since the last pass) is calm...
        for s in 601..720 {
            c.seen(2 * b, b, at(s));
        }
        assert_eq!(c.settle(at(719)), None, "two minutes not up yet");
        // ...but a pass that found only one block left resets the clock.
        c.seen(b, b, at(719));
        assert_eq!(c.settle(at(721)), None);
        assert_eq!(c.settle(at(719 + 120)), Some(2), "two calm minutes: back to two");
        // Silence right after stepping back: it grows again, and waits twice as long.
        assert_eq!(c.silent(1, at(900)), Some(3));
        assert_eq!(c.settle(at(900 + 120)), None);
        assert_eq!(c.settle(at(900 + 240)), Some(2));
        // A long stall grows nothing but still is not calm.
        assert_eq!(c.silent(5, at(2000)), None);
        assert_eq!(c.blocks, 2);
        // Two silent at once grow by two; the top is four blocks.
        assert_eq!(c.silent(2, at(3000)), Some(4));
        assert_eq!(c.silent(1, at(3001)), None);
        assert_eq!(c.blocks, MOST_IN_HAND);
        // Off the ASIO clock there is nothing to judge, so it holds.
        c.unknown(at(3500));
        assert_eq!(c.settle(at(3501)), None);
    }

    #[test]
    fn cushion_wait_tops_out() {
        let t0 = Instant::now();
        let mut c = Cushion::new(t0);
        let mut t = t0;
        for _ in 0..10 {
            t += Duration::from_secs(1);
            c.silent(1, t);
            t += c.calm_need;
            assert_eq!(c.settle(t), Some(2));
        }
        assert_eq!(c.calm_need, CALM_MOST);
    }

    #[test]
    fn lockstep_input_rides_out_jitter_and_blends_the_drop() {
        let mut i = Input::new(dev("x"));
        i.ch = 1;
        let mut g = Glitches::default();
        let pace = Pace::Lockstep { window: 512 };
        let tick = |i: &mut Input, g: &mut Glitches| {
            i.queue.extend(std::iter::repeat(1.0).take(256));
            i.block.clear();
            i.block.resize(256, 0.0);
            i.deal(256, pace, g);
        };
        // Steady: a block in, a block out.
        i.edge.tail = 0;
        for _ in 0..2 {
            tick(&mut i, &mut g);
            assert!(i.block.iter().all(|x| *x == 1.0));
        }
        assert_eq!(g, Glitches::default());
        // An extra block arrives and stays: kept for one tick, dropped on the next.
        i.queue.extend(std::iter::repeat(1.0).take(256));
        for t in 0..3 {
            tick(&mut i, &mut g);
            assert_eq!(g.in_drops, (t >= 1) as u64, "tick {t}");
            assert!(i.block.iter().all(|x| *x == 1.0));
        }
        assert_eq!(g.in_drop_frames, 256);
        assert_eq!(g.in_gaps, 0);
    }

    #[test]
    fn gap_dies_away_and_comes_back_without_a_step() {
        let mut e = Edge::default();
        e.tail = 0;
        // Steady 0.5 sound, then a block with nothing in it.
        let mut b = vec![0.5f32; 256];
        e.shape(&mut b, 1, 256);
        assert!(b.iter().all(|x| *x == 0.5));
        let mut gap = vec![0.0f32; 256];
        e.shape(&mut gap, 1, 0);
        assert!(gap[0] < 0.5 && gap[0] > 0.49, "carries on from the last sound");
        assert!(gap.windows(2).all(|w| w[1] <= w[0]), "only dies away");
        assert_eq!(gap[EDGE - 1], 0.0);
        assert!(gap[EDGE..].iter().all(|x| *x == 0.0));
        // Sound returns: it fades in rather than starting at full level.
        let mut back = vec![0.5f32; 256];
        e.shape(&mut back, 1, 256);
        assert!(back[0] < 0.01);
        assert!(back.windows(2).take(EDGE - 1).all(|w| w[1] >= w[0]));
        assert_eq!(back[EDGE], 0.5);
        // A short block mid-gap ends in a decay, not a cliff.
        let mut part = vec![0.5f32; 256];
        e.shape(&mut part, 1, 100);
        assert_eq!(part[99], 0.5);
        assert!(part[100] < 0.5 && part[100] > 0.49);
    }

    #[test]
    fn skip_blends_old_position_into_new() {
        // Sound at 0 up to the skip, then 1: a plain skip would jump 0 to 1.
        let drop = 100;
        let mut q: Vec<f32> = (0..200).map(|i| if i < drop { 0.0 } else { 1.0 }).collect();
        fade_over(&mut q, 1, drop, FADE);
        let out = &q[drop..];
        assert!(out[0] > 0.0 && out[0] < 0.05, "starts next to where it was");
        assert!(out[..FADE].windows(2).all(|w| w[1] > w[0]), "climbs steadily");
        assert!(out[FADE - 1] < 1.0);
        assert!(out[FADE..].iter().all(|x| *x == 1.0));
        // No skip: untouched. Skip near the end: blends only what is there.
        let mut same = vec![0.25f32; 100];
        fade_over(&mut same, 1, 0, FADE);
        assert!(same.iter().all(|x| *x == 0.25));
        let mut short = vec![1.0f32; 20];
        fade_over(&mut short, 1, 18, FADE);
        assert_eq!(short.len(), 20);
        // Stereo frames blend per channel.
        let mut st = vec![0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.0];
        fade_over(&mut st, 2, 2, 2);
        assert!(st[4] < 0.5 && st[5] > 0.5);
    }

    #[test]
    fn glitch_message_names_only_what_happened() {
        let a = Glitches::default();
        let b = Glitches { out_underruns: 2, late_ticks: 1, worst_tick_ms: 7.25, ..a.clone() };
        let msg = b.since(&a);
        assert!(msg.contains("2 silent blocks") && msg.contains("1 late mix") && !msg.contains("gap"), "{msg}");
        assert_eq!(b.total(), 3);
        let c = Glitches { asio_in_drops: 2, ..a.clone() };
        assert!(c.since(&a).contains("2 ASIO input drops"), "{}", c.since(&a));
        assert_eq!(c.total(), 2);
    }

    #[test]
    fn take_plan_cuts_back_without_starving() {
        // ASIO keeps at most what the tick needs (n.max(block)).
        // In step: one block in, one block out, nothing dropped.
        assert_eq!(take_plan(256, 256, 0, 256), (0, 256));
        // Woke late: two blocks wanted, two waiting.
        assert_eq!(take_plan(512, 512, 0, 512), (0, 512));
        // One block ran ahead once: it goes now instead of adding a block of delay for good.
        assert_eq!(take_plan(512, 256, 0, 256), (256, 256));
        // Short: play what there is.
        assert_eq!(take_plan(100, 256, 0, 256), (0, 100));
        // Windows device path: cut back to the prime, never below what is wanted.
        assert_eq!(take_plan(5000, 256, 720, 4560), (4280, 256));
        assert_eq!(take_plan(5000, 1000, 720, 4560), (4000, 1000));
    }

    #[test]
    fn asio_names_route_like_devices() {
        let mut s = Session::default();
        s.master.to = "device:asio:VB-Matrix VASIO-32 1/2".into();
        let mut mic = track("tlm", "none");
        mic.from = Some(dev("asio:VB-Matrix VASIO-32"));
        mic.input = "1/2".into();
        mic.mic = Some(true);
        s.tracks.push(mic);
        let mut sb = track("sb", "master");
        sb.from = Some(dev("asio:VB-Matrix VASIO-32"));
        sb.input = "9/10".into();
        s.tracks.push(sb);
        s.returns.push(ret("game", "device:asio:VB-Matrix VASIO-32 3/4"));
        s.returns.push(ret("vis", "device:asio:VB-Matrix VASIO-32 11/12"));
        assert!(s.check().is_ok());
        let outs = s.outputs();
        assert_eq!(outs, vec!["asio:VB-Matrix VASIO-32 1/2", "asio:VB-Matrix VASIO-32 3/4", "asio:VB-Matrix VASIO-32 11/12"], "the master opens once, without the prefix");
        assert_eq!(source_key(s.tracks[0].from.as_ref().unwrap()), source_key(s.tracks[1].from.as_ref().unwrap()), "every track shares one ASIO input");
        assert!(!loops_back("VB-Matrix VASIO-32", false, &outs));
    }

    #[test]
    fn name_helpers_match_the_allocating_ones() {
        for name in ["  Mic (USB) ", "Ünïcode Μικρόφωνο", "plain"] {
            let mut low = String::from("junk");
            push_lower(name.trim(), &mut low);
            assert_eq!(low, format!("junk{}", name.trim().to_lowercase()));
            let f = SourceSpec::Device { device: name.to_string() };
            let mut k = String::from("old");
            source_key_into(&f, &mut k);
            assert_eq!(k, format!("device:{}", name.trim().to_lowercase()));
            assert_eq!(k, source_key(&f));
        }
        let mut dst = String::from("a");
        put(&mut dst, "b");
        put(&mut dst, "b");
        assert_eq!(dst, "b");
    }

    #[test]
    fn asio_mic_mute_only_hits_the_mic_track() {
        let bank = Bank::new(fx::seed(), None);
        bank.muted.store(true, Ordering::Relaxed);
        // Twelve channels: the mic on 1/2 at 0.5, the desktop on 3/4 at 0.25.
        let raw: Vec<f32> = (0..32).flat_map(|_| (0..12).map(|c| if c < 2 { 0.5 } else if c < 4 { 0.25 } else { 0.0 })).collect();
        let run = |input: &str, mic: Option<bool>| {
            let mut s = Session::default();
            s.master.to = "asio:VB-Matrix VASIO-32 1/2".into();
            let mut t = track("t", "master");
            t.from = Some(dev("asio:VB-Matrix VASIO-32"));
            t.input = input.into();
            t.mic = mic;
            s.tracks.push(t);
            let mut m = Mixer::new(48_000);
            let mut peak = 0f32;
            for _ in 0..8 {
                peak = 0.0;
                let mut src = |t: &Track| Some(Block { raw: &raw, ch: 12, mic: t.mic.unwrap_or(false) });
                let mut out = |_: &str, b: &[f32]| peak = b.iter().fold(peak, |a, x| a.max(x.abs()));
                m.tick(&s, 32, &bank, &mut src, &mut out, &mut |_, _| {});
            }
            peak
        };
        assert!(run("1/2", Some(true)) < 1e-6, "the mic track goes silent");
        assert!(run("3/4", None) > 0.1, "the desktop pair keeps playing");
        assert!(run("1/2", None) > run("3/4", None), "the pair picked is the one that plays");
    }

    /// Several tracks on built-in chains, pre and post sends, returns with
    /// their own effects and a master chain.
    fn busy() -> (Session, fx::FxFile) {
        let mut f = fx::seed();
        let chain = |name: &str, effects: Vec<fx::EffectCfg>| fx::ChainCfg { name: name.into(), about: String::new(), effects };
        f.chains.push(chain("Verb", vec![fx::EffectCfg::new("reverb", true, "", &[("size", 80.0), ("mix", 40.0)]), fx::EffectCfg::new("delay", true, "", &[])]));
        f.chains.push(chain(
            "Crunch",
            vec![
                fx::EffectCfg::new("distortion", true, "", &[("drive", 30.0), ("style", 2.0), ("output", -10.0)]),
                fx::EffectCfg::new("bitcrush", true, "", &[]),
                fx::EffectCfg::new("pitch", true, "", &[("semitones", 3.0)]),
            ],
        ));
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.master.effects = "Voice".into();
        s.master.arm = true;
        let mut chat = ret("chat", "master");
        chat.effects = "Verb".into();
        chat.arm = true;
        s.returns.push(chat);
        let mut side = ret("side", "device:Side");
        side.effects = "Crunch".into();
        s.returns.push(side);
        s.returns.push(ret("dry", "master"));
        let names = ["Voice", "Crunch", "Verb", "", "Voice", "Crunch", "Verb", "Voice", "", "Crunch"];
        for (i, name) in names.iter().enumerate() {
            let mut t = track(&format!("t{i}"), if i % 3 == 2 { "device:Own" } else { "master" });
            t.effects = name.to_string();
            t.volume = 0.4 + 0.05 * i as f32;
            t.pan = (i as f32 - 4.5) / 10.0;
            t.arm = i % 3 == 0;
            t.sends.insert("chat".into(), Send { level: 0.3, pre: i % 2 == 0, off: false });
            if i % 4 == 1 {
                t.sends.insert("side".into(), Send { level: 0.6, pre: false, off: false });
            }
            if i == 5 {
                t.sends.insert("dry".into(), Send { level: 1.0, pre: true, off: false });
            }
            s.tracks.push(t);
        }
        (s, f)
    }

    /// Every output and recording over `ticks` blocks, with `workers` mix workers.
    fn run_busy(s: &Session, f: &fx::FxFile, workers: usize, ticks: usize) -> Vec<(String, Vec<u32>)> {
        fx::flush_denormals();
        let bank = Bank::new(f.clone(), None);
        let mut m = Mixer::new(48_000);
        m.set_workers(workers);
        m.budget = Some(Duration::from_secs(10)); // never skip here, however slow the test PC is
        let n = 256;
        let mut outs: Vec<(String, Vec<u32>)> = Vec::new();
        let mut recs: Vec<(String, Vec<u32>)> = Vec::new();
        for k in 0..ticks {
            // A different tone on every track and every block.
            let raws: Vec<Vec<f32>> = (0..s.tracks.len())
                .map(|i| (0..n * 2).map(|j| (((k * n * 2 + j) as f32) * 0.013 * (i + 1) as f32).sin() * 0.6).collect())
                .collect();
            let mut src = |t: &Track| {
                let i = s.tracks.iter().position(|x| x.id == t.id).unwrap();
                Some(Block { raw: &raws[i], ch: 2, mic: i == 0 })
            };
            let mut out = |d: &str, b: &[f32]| outs.push((format!("{k} {d}"), b.iter().map(|x| x.to_bits()).collect()));
            let mut rec = |id: &str, b: &[f32]| recs.push((format!("{k} rec {id}"), b.iter().map(|x| x.to_bits()).collect()));
            m.tick(s, n, &bank, &mut src, &mut out, &mut rec);
        }
        assert_eq!(m.pool.as_ref().map(|p| p.workers()).unwrap_or(0), workers);
        assert_eq!(m.skips, 0, "nothing was skipped");
        outs.extend(recs);
        outs
    }

    #[test]
    fn parallel_effects_match_the_serial_mix() {
        let (s, f) = busy();
        let want = run_busy(&s, &f, 0, 12);
        assert!(want.iter().any(|(_, b)| b.iter().any(|x| f32::from_bits(*x).abs() > 1e-3)), "the session makes sound");
        // One worker, a few, and fewer workers than the eight track chains.
        for workers in [1, 2, 6] {
            let got = run_busy(&s, &f, workers, 12);
            assert_eq!(got.len(), want.len());
            for ((ka, a), (kb, b)) in want.iter().zip(&got) {
                assert_eq!(ka, kb);
                assert!(a == b, "{workers} workers changed {ka}");
            }
        }
    }

    // ------------------------------------------------------------ PDC tests
    // A Limiter at 10 ms lookahead holds sound back 481 frames at 48 kHz
    // (480 of lookahead + 1, pinned by the impulse test in fx::effects);
    // at 6.25 ms it is 301. The impulse lands at frame 512 (block 2), after
    // every slot fade is done, so first-peak frames read the timelines.

    fn pdc_fx() -> fx::FxFile {
        let mut f = fx::seed();
        let chain = |name: &str, ms: f32, on: bool| fx::ChainCfg { name: name.into(), about: String::new(), effects: vec![fx::EffectCfg::new("limiter", on, "", &[("lookahead", ms)])] };
        f.chains.push(chain("Lat10", 10.0, true));
        f.chains.push(chain("LatG", 6.25, true));
        f.chains.push(chain("LatOff", 10.0, false));
        f
    }

    fn pdc_run(s: &Session, f: &fx::FxFile, pdc: bool, bypass: bool, ring_id: &str) -> (Vec<f32>, HashMap<String, Vec<f32>>, usize) {
        let bank = Bank::new(f.clone(), None);
        if bypass {
            bank.bypass.store(true, Ordering::Relaxed);
        }
        let mut m = Mixer::new(48_000);
        m.set_pdc(pdc);
        let blocks = 10usize;
        let raws: Vec<Vec<f32>> = (0..blocks)
            .map(|k| {
                let mut v = vec![0.0; 512];
                if k == 2 {
                    v[0] = 0.5;
                    v[1] = 0.5;
                }
                v
            })
            .collect();
        let last = s.tracks.last().map(|t| t.id.clone()).unwrap_or_default();
        let mut at = 0usize;
        let mut master: Vec<f32> = Vec::new();
        let mut recs: HashMap<String, Vec<f32>> = Default::default();
        for _ in 0..blocks {
            let mut src = |t: &Track| {
                let cur = at;
                if t.id == last {
                    at += 1;
                }
                Some(Block { raw: &raws[cur.min(blocks - 1)], ch: 2, mic: false })
            };
            let mut out = |d: &str, b: &[f32]| {
                if d == s.master.to {
                    master.extend_from_slice(b);
                }
            };
            let mut rec = |id: &str, b: &[f32]| recs.entry(id.to_string()).or_default().extend_from_slice(b);
            m.tick(s, 256, &bank, &mut src, &mut out, &mut rec);
        }
        let ring = m.pdc_delays.get(ring_id).map(|d| d.ring.len() / 2).unwrap_or(0);
        (master, recs, ring)
    }

    fn first_peak(v: &[f32]) -> Option<usize> {
        v.chunks_exact(2).position(|fr| fr.iter().any(|x| x.abs() > 0.1))
    }

    fn frame_amp(v: &[f32], f: usize) -> f32 {
        v.get(f * 2..f * 2 + 2).map(|fr| fr.iter().fold(0f32, |a, x| a.max(x.abs()))).unwrap_or(0.0)
    }

    #[test]
    fn pdc_target_is_the_largest_path_clamped_to_the_cap() {
        let paths = vec![("a".to_string(), 0), ("b".to_string(), 10_000_000)];
        let (target, comps) = pdc_targets(&paths, 9_600);
        assert_eq!(target, 9_600);
        assert_eq!(comps, vec![("a".to_string(), 9_600), ("b".to_string(), 0)]);
        let (t2, c2) = pdc_targets(&[], 9_600);
        assert_eq!(t2, 0);
        assert!(c2.is_empty());
    }

    #[test]
    fn pdc_lines_up_a_latent_track_and_manual_delay_stays_after_the_record_tap() {
        let f = pdc_fx();
        let build = |mute: &str, manual_b: bool| {
            let mut s = Session::default();
            s.master.to = "Phones".into();
            let mut a = track("a", "master");
            a.arm = true;
            a.mute = mute == "a";
            let mut b = track("b", "master");
            b.effects = "Lat10".into();
            b.arm = true;
            b.mute = mute == "b";
            b.delay_ms = if manual_b { 5.0 } else { 0.0 };
            s.tracks = vec![a, b];
            s
        };
        // PDC on: the dry track is held back 481 to meet the limiter track.
        let (out_a, _, ring) = pdc_run(&build("b", false), &f, true, false, "a");
        assert_eq!(first_peak(&out_a), Some(512 + 481), "the dry track waits for the latent one");
        assert_eq!(ring, 9_601, "the comp ring is sized to the 200 ms cap, not the lag");
        let (out_b, _, _) = pdc_run(&build("a", false), &f, true, false, "b");
        assert_eq!(first_peak(&out_b), Some(512 + 481), "the latent track keeps its own timeline");
        // Manual Track Delay adds in the playback path only: the record tap
        // (comp applied, manual not) lines up, playback lands comp + 240.
        let (_, recs) = { let (o, r, _) = pdc_run(&build("", true), &f, true, false, "a"); (o, r) };
        assert_eq!(first_peak(&recs["a"]), Some(512 + 481));
        assert_eq!(first_peak(&recs["b"]), Some(512 + 481), "the record tap never hears manual delay");
        let (out_bm, _, _) = pdc_run(&build("a", true), &f, true, false, "b");
        assert_eq!(first_peak(&out_bm), Some(512 + 481 + 240), "playback adds manual delay on top of comp");
        // PDC off: no comp anywhere, the record taps sit on their own timelines.
        let (_, recs_off, _) = pdc_run(&build("", true), &f, false, false, "a");
        assert_eq!(first_peak(&recs_off["a"]), Some(512));
        assert_eq!(first_peak(&recs_off["b"]), Some(512 + 481));
    }

    #[test]
    fn pdc_counts_a_groups_latency_in_its_members_paths() {
        let f = pdc_fx();
        let build = |mute: &str| {
            let mut s = Session::default();
            s.master.to = "Phones".into();
            let mut a = track("a", "master");
            a.effects = "Lat10".into();
            a.group = "g".into();
            a.mute = mute.contains('a');
            let mut b = track("b", "master");
            b.group = "g".into();
            b.mute = mute.contains('b');
            let mut c = track("c", "master");
            c.mute = mute.contains('c');
            let mut g = grp("g", "master");
            g.effects = "LatG".into();
            s.tracks = vec![a, b, c];
            s.groups.push(g);
            s
        };
        // Paths: a 481+301, b 301, c 0; target 782. Every member (and the
        // ungrouped track) lands at 512 + 782 at the master.
        for who in ["a", "b", "c"] {
            let (out, _, _) = pdc_run(&build(&who_solo(who)), &f, true, false, who);
            assert_eq!(first_peak(&out), Some(512 + 782), "{who} lines up at the master");
        }
    }

    fn who_solo(who: &str) -> String {
        // `build` mutes by name: mute the other two, keep `who` playing.
        ["a", "b", "c"].iter().filter(|x| **x != who).cloned().collect()
    }

    #[test]
    fn pdc_lines_the_dry_sound_up_with_every_return() {
        let f = pdc_fx();
        let build = |low_track: bool, low_ret: bool| {
            let mut s = Session::default();
            s.master.to = "Phones".into();
            let mut t = track("t", "master");
            t.low_delay = low_track;
            t.sends.insert("r0".into(), Send { level: 1.0, pre: false, off: false });
            t.sends.insert("r1".into(), Send { level: 1.0, pre: false, off: false });
            s.tracks.push(t);
            s.returns.push(ret("r0", "master"));
            let mut r1 = ret("r1", "master");
            r1.effects = "Lat10".into();
            r1.low_delay = low_ret;
            s.returns.push(r1);
            s
        };
        let (out, _, _) = pdc_run(&build(false, false), &f, true, false, "r0");
        assert_eq!(first_peak(&out), Some(512 + 481), "dry and both returns land together");
        let all = frame_amp(&out, 512 + 481);
        // The track's own sound is told to stay fast: it leaves at once.
        let (out, _, _) = pdc_run(&build(true, false), &f, true, false, "r0");
        assert_eq!(first_peak(&out), Some(512), "a low delay track is never held back");
        let dry = frame_amp(&out, 512);
        assert!((all - dry - frame_amp(&out, 512 + 481)).abs() < 0.01 && all > 2.5 * dry, "three copies on one sample: {all} against {dry}");
        // The slow return left out of it: nothing else has to wait for it.
        let (out, _, _) = pdc_run(&build(false, true), &f, true, false, "r0");
        assert_eq!(first_peak(&out), Some(512));
        assert!(frame_amp(&out, 512) > 1.7 * dry, "the dry sound and the fast return together");
        // Off, nothing waits at all.
        let (out, _, _) = pdc_run(&build(false, false), &f, false, false, "r0");
        assert_eq!(first_peak(&out), Some(512));
    }

    #[test]
    fn pdc_low_delay_track_does_not_wait_for_a_slow_neighbour() {
        let f = pdc_fx();
        let mut s = Session::default();
        s.master.to = "Phones".into();
        let mut mic = track("mic", "master");
        mic.low_delay = true;
        let mut b = track("b", "master");
        b.effects = "Lat10".into();
        b.mute = true;
        s.tracks = vec![mic, b];
        let (out, _, _) = pdc_run(&s, &f, true, false, "mic");
        assert_eq!(first_peak(&out), Some(512));
        s.tracks[0].low_delay = false;
        let (out, _, _) = pdc_run(&s, &f, true, false, "mic");
        assert_eq!(first_peak(&out), Some(512 + 481));
    }

    #[test]
    fn pdc_sends_from_a_slow_group_land_with_the_group() {
        let f = pdc_fx();
        let mut s = Session::default();
        s.master.to = "Phones".into();
        let mut g = grp("g", "master");
        g.effects = "LatG".into();
        s.groups.push(g);
        let mut t = track("t", "master");
        t.group = "g".into();
        t.sends.insert("r".into(), Send { level: 1.0, pre: false, off: false });
        s.tracks.push(t);
        s.returns.push(ret("r", "master"));
        let (out, _, _) = pdc_run(&s, &f, true, false, "t");
        let at = first_peak(&out).unwrap();
        assert!(at > 512 + 290, "the return waits for the group's effects: {at}");
        assert!(frame_amp(&out, at) > 0.6, "both paths on one sample: {}", frame_amp(&out, at));
    }

    #[test]
    fn pdc_off_bypass_an_off_slot_and_zero_latency_leave_sound_untouched() {
        let f = pdc_fx();
        let build = |b_chain: &str, mute_b: bool| {
            let mut s = Session::default();
            s.master.to = "Phones".into();
            let mut a = track("a", "master");
            a.arm = true;
            let mut b = track("b", "master");
            b.effects = b_chain.into();
            b.arm = true;
            b.mute = mute_b;
            s.tracks = vec![a, b];
            s
        };
        let (off, _, _) = pdc_run(&build("Lat10", true), &f, false, false, "a");
        assert_eq!(first_peak(&off), Some(512), "off: the dry track plays at once");
        let (bypassed, _, _) = pdc_run(&build("Lat10", true), &f, true, true, "a");
        assert_eq!(first_peak(&bypassed), Some(512), "bypassed: no comp either");
        let (slot_off, _, _) = pdc_run(&build("LatOff", false), &f, true, false, "b");
        assert_eq!(first_peak(&slot_off), Some(512), "a switched-off latent slot holds nothing back");
        // PDC on with no latency anywhere is byte-identical to off.
        let (want_out, want_recs, _) = pdc_run(&build("", false), &f, false, false, "a");
        let (got_out, got_recs, _) = pdc_run(&build("", false), &f, true, false, "a");
        assert_eq!(got_out, want_out);
        assert_eq!(got_recs, want_recs);
    }

    /// Run each built chain through a block of silence so its slots finish
    /// their 10 ms fade-in: a fresh slot reports no latency until then
    /// (reported latency follows the crossfade level), and the refresh
    /// signature sees it settle at the chain's full latency.
    fn warm_pdc_chains(m: &mut Mixer, bank: &Bank) {
        for c in m.chains.values_mut() {
            let mut b = vec![0.0f32; 4800];
            c.process(bank, &mut b);
        }
    }

    #[test]
    fn pdc_refresh_rebuilds_only_when_the_session_or_latencies_change() {
        let f = pdc_fx();
        let bank = Bank::new(f, None);
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.tracks.push(track("a", "master"));
        let mut b = track("b", "master");
        b.effects = "Lat10".into();
        s.tracks.push(b);
        let mut m = Mixer::new(48_000);
        m.set_pdc(true);
        m.pdc_refresh(&s, &bank, false);
        warm_pdc_chains(&mut m, &bank);
        m.pdc_refresh(&s, &bank, false);
        assert_eq!(m.pdc_target_t, 481, "the latent track sets the target");
        assert_eq!(m.pdc_comp.get("a"), Some(&481));
        assert_eq!(m.pdc_comp.get("b"), Some(&0));
        assert_eq!(m.pdc_lat.get("b"), Some(&481));
        // Nothing changed: the refresh early-outs and leaves the comp map
        // exactly as it found it (a corrupted entry is not rewritten).
        m.pdc_comp.insert("a".into(), 999);
        m.pdc_refresh(&s, &bank, false);
        assert_eq!(m.pdc_comp.get("a"), Some(&999), "an unchanged refresh does not rebuild targets");
        assert_eq!(m.pdc_target_t, 481);
        // An effects-name change is a settings change: rebuild.
        s.tracks[1].effects = String::new();
        m.pdc_refresh(&s, &bank, false);
        assert_eq!(m.pdc_target_t, 0, "with no latency left the target falls to zero");
        assert_eq!(m.pdc_comp.get("a"), Some(&0));
        assert_eq!(m.pdc_lat.get("b"), Some(&0), "the latency cache follows in place");
        // Switching compensation off drops the lines and the signature,
        // so switching back on rebuilds from the session as it now is.
        m.set_pdc(false);
        assert!(m.pdc_comp.is_empty() && !m.pdc_valid, "off forgets the computed targets");
        s.tracks[1].effects = "Lat10".into();
        m.set_pdc(true);
        m.pdc_refresh(&s, &bank, false);
        warm_pdc_chains(&mut m, &bank);
        m.pdc_refresh(&s, &bank, false);
        assert_eq!(m.pdc_target_t, 481, "re-enabling rebuilds against the current chains");
    }

    #[test]
    fn pdc_over_cap_warning_latches_when_the_raw_max_oscillates() {
        // Two chains past the 200 ms cap (21 and 22 ten-ms limiters).
        let mut f = fx::seed();
        let big = |name: &str, n: usize| fx::ChainCfg {
            name: name.into(),
            about: String::new(),
            effects: (0..n).map(|_| fx::EffectCfg::new("limiter", true, "", &[("lookahead", 10.0)])).collect(),
        };
        f.chains.push(big("LatBig21", 21));
        f.chains.push(big("LatBig22", 22));
        let bank = Bank::new(f, None);
        let mut s = Session::default();
        s.master.to = "Phones".into();
        let mut b = track("b", "master");
        b.effects = "LatBig21".into();
        s.tracks.push(b);
        let mut m = Mixer::new(48_000);
        m.set_pdc(true);
        m.pdc_refresh(&s, &bank, false);
        warm_pdc_chains(&mut m, &bank);
        m.pdc_refresh(&s, &bank, false);
        assert!(m.pdc_target_t > 0 && m.pdc_warnings == 1, "past the cap warns once: target {}, warnings {}", m.pdc_target_t, m.pdc_warnings);
        // Oscillate between the two over-cap values: each switch rebuilds,
        // but the warning does not fire again.
        for name in ["LatBig22", "LatBig21", "LatBig22"] {
            s.tracks[0].effects = name.into();
            m.pdc_refresh(&s, &bank, false);
            warm_pdc_chains(&mut m, &bank);
            m.pdc_refresh(&s, &bank, false);
            assert_eq!(m.pdc_warnings, 1, "oscillating to {name} must not re-warn");
        }
    }

    #[test]
    fn a_fresh_chain_is_impulse_probed_and_left_ready_to_play() {
        let bank = Bank::new(pdc_fx(), None);
        let mut s = Session::default();
        s.master.to = "Phones".into();
        let mut b = track("b", "master");
        b.effects = "Lat10".into();
        s.tracks.push(b);
        let mut m = Mixer::new(48_000);
        m.set_pdc(true);
        m.pdc_refresh(&s, &bank, false);
        assert_eq!(m.pdc_meas.get("b"), Some(&(bank.version(), 481)), "the probe heard the limiter's real lag, not its report");
        // The probed chain is handed back ready to play: warming it and
        // refreshing again sees the full, agreeing report drive the target.
        warm_pdc_chains(&mut m, &bank);
        m.pdc_refresh(&s, &bank, false);
        assert_eq!(m.pdc_lat.get("b"), Some(&481));
        assert_eq!(m.pdc_target_t, 481);
    }

    #[test]
    fn a_measured_latency_stands_in_for_a_report_it_agrees_with() {
        let bank = Bank::new(pdc_fx(), None);
        let mut m = Mixer::new(48_000);
        m.set_pdc(true);
        let mut c = Box::new(fx::Chain::new("Inst", 48_000, 2));
        c.test_slots(&bank, vec![(Box::new(InstProbe { level: 0.0, lat: 100, fire_at: usize::MAX, calls: 0, fired: false }) as Box<dyn crate::fx::effects::Effect>, false)]);
        m.chains.insert("x".into(), c);
        m.pdc_meas.insert("x".into(), (bank.version(), 102));
        assert_eq!(m.pdc_read_lat(&bank, "x", "Inst", 9_600), 102, "a measurement within two frames is believed");
        m.pdc_meas.insert("x".into(), (bank.version().wrapping_sub(1), 102));
        assert_eq!(m.pdc_read_lat(&bank, "x", "Inst", 9_600), 100, "a stale measurement falls back to the current report");
        m.pdc_meas.insert("x".into(), (bank.version(), 5_000));
        assert_eq!(m.pdc_read_lat(&bank, "x", "Inst", 9_600), 100, "a wild measurement leaves the report alone");
    }

    #[test]
    fn a_measurement_only_overrides_a_report_it_agrees_with() {
        assert_eq!(pdc_effective(481, Some(481), 9_600), 481);
        assert_eq!(pdc_effective(481, Some(483), 9_600), 483, "a frame of measurement error is believed");
        assert_eq!(pdc_effective(481, Some(0), 9_600), 481, "a dry reading does not erase a real report");
        assert_eq!(pdc_effective(0, Some(500), 9_600), 0, "a wet echo is not latency");
        assert_eq!(pdc_effective(100, Some(10_000), 9_600), 100, "past the cap is never believed");
        assert_eq!(pdc_effective(481, None, 9_600), 481, "no probe, the report stands");
    }

    #[test]
    fn delay_ramp_blends_between_read_heads_instead_of_stepping() {
        let rate = 48_000u32;
        let frames = 1000usize;
        let block = 256usize;
        let input: Vec<Vec<f32>> = (0..12)
            .map(|b| {
                (b * block..(b + 1) * block)
                    .flat_map(|i| {
                        let x = (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin();
                        [x, x]
                    })
                    .collect()
            })
            .collect();
        let max_step = |v: &[f32]| v.windows(2).map(|w| (w[0] - w[1]).abs()).fold(0.0, f32::max);
        // The line settles at 100, then the target moves to 500 at block 4.
        let mut smooth = HashMap::new();
        let mut out = Vec::new();
        for (i, raw) in input.iter().enumerate() {
            let mut v = raw.clone();
            Delay::run_samples_smooth(&mut smooth, "x", if i < 4 { 100 } else { 500 }, frames, &mut v, PDC_RAMP_FRAMES);
            out.extend_from_slice(&v);
        }
        let at = 4 * block * 2;
        let ramped = max_step(&out[at - 1..at + PDC_RAMP_FRAMES * 2]);
        assert!(ramped < 0.2, "the ramp stays smooth: {ramped}");
        // The same change without the ramp really would jump: proof the
        // bound above means something.
        let mut abrupt = HashMap::new();
        let mut out2 = Vec::new();
        for (i, raw) in input.iter().enumerate() {
            let mut v = raw.clone();
            Delay::run_samples(&mut abrupt, "x", if i < 4 { 100 } else { 500 }, frames, &mut v);
            out2.extend_from_slice(&v);
        }
        assert!(max_step(&out2[at - 1..at + 64]) > 0.5, "an unramped change steps");
        // Once the fade is done it is exactly the settled line, and the same
        // run gives the same samples.
        let mut reference = HashMap::new();
        let mut want = Vec::new();
        for raw in &input {
            let mut v = raw.clone();
            Delay::run_samples(&mut reference, "x", 500, frames, &mut v);
            want.extend_from_slice(&v);
        }
        let tail = 6 * block * 2;
        assert_eq!(out[tail..], want[tail..], "the ramp converges on the new lag");
        let mut again = HashMap::new();
        let mut out3 = Vec::new();
        for (i, raw) in input.iter().enumerate() {
            let mut v = raw.clone();
            Delay::run_samples_smooth(&mut again, "x", if i < 4 { 100 } else { 500 }, frames, &mut v, PDC_RAMP_FRAMES);
            out3.extend_from_slice(&v);
        }
        assert_eq!(out, out3, "the ramp is deterministic");
    }

    #[test]
    fn delay_retarget_finishes_the_active_blend() {
        let mut lines = HashMap::new();
        let mut next = |lag, frames: usize| {
            let mut input = vec![0.0; frames * 2];
            Delay::run_samples_smooth(&mut lines, "x", lag, 1024, &mut input, 128);
            let line = &lines["x"];
            (line.from, line.lag, line.fade)
        };
        assert_eq!(next(100, 256), (100, 100, 0));
        assert_eq!(next(200, 64), (100, 200, 64));
        assert_eq!(next(300, 64), (100, 200, 0));
        assert_eq!(next(300, 64), (200, 300, 64));
    }

    #[test]
    fn a_zero_target_fades_out_and_gives_the_line_back() {
        let mut lines = HashMap::new();
        let mut v = vec![1.0f32; 512];
        Delay::run_samples_smooth(&mut lines, "z", 50, 1000, &mut v, 64);
        assert!(lines.contains_key("z"));
        let mut v2 = vec![1.0f32; 512];
        Delay::run_samples_smooth(&mut lines, "z", 0, 1000, &mut v2, 64);
        assert!(!lines.contains_key("z"), "a zero target fades out and gives the line back");
        assert!(v2.iter().all(|x| x.is_finite()));
    }

    /// A fake instrument for MIDI-track tests: reports `lat`, and puts one
    /// impulse out on its `fire_at`-th block.
    struct InstProbe {
        level: f32,
        lat: u32,
        fire_at: usize,
        calls: usize,
        fired: bool,
    }

    impl crate::fx::effects::Effect for InstProbe {
        fn set(&mut self, _p: &[f32]) {}
        fn latency_samples(&self) -> u32 {
            self.lat
        }
        fn process(&mut self, buf: &mut [f32]) {
            if !self.fired && self.calls == self.fire_at {
                buf[0] = self.level;
                buf[1] = self.level;
                self.fired = true;
            }
            self.calls += 1;
        }
    }

    /// Runs a session with one injected fake instrument on track "m" for ten
    /// 256-frame blocks (the audio impulse is on block 2, the instrument fires
    /// on block 5) and gives the master output and every record tap.
    fn pdc_midi_run(s: &Session, bank: &Bank, pdc: bool) -> (Vec<f32>, HashMap<String, Vec<f32>>) {
        let blocks = 10usize;
        let raws: Vec<Vec<f32>> = (0..blocks)
            .map(|k| {
                let mut v = vec![0.0; 512];
                if k == 2 {
                    v[0] = 0.5;
                    v[1] = 0.5;
                }
                v
            })
            .collect();
        let mut m = Mixer::new(48_000);
        m.set_pdc(pdc);
        let mut c = Box::new(fx::Chain::new("Inst", 48_000, 2));
        c.test_slots(bank, vec![(Box::new(InstProbe { level: 0.5, lat: 100, fire_at: 5, calls: 0, fired: false }) as Box<dyn crate::fx::effects::Effect>, true)]);
        m.chains.insert("m".into(), c);
        let mut master: Vec<f32> = Vec::new();
        let mut recs: HashMap<String, Vec<f32>> = Default::default();
        let mut at = 0usize;
        for _ in 0..blocks {
            let mut src = |t: &Track| {
                let cur = at;
                if t.id == "a" {
                    at += 1;
                }
                Some(Block { raw: &raws[cur.min(blocks - 1)], ch: 2, mic: false })
            };
            let mut out = |d: &str, b: &[f32]| {
                if d == "Phones" {
                    master.extend_from_slice(b);
                }
            };
            let mut rec = |id: &str, b: &[f32]| recs.entry(id.to_string()).or_default().extend_from_slice(b);
            m.tick(s, 256, bank, &mut src, &mut out, &mut rec);
        }
        (master, recs)
    }

    #[test]
    fn pdc_midi_monitor_skips_the_hold_its_take_keeps() {
        // A MIDI instrument at 100 frames against an audio track whose 10 ms
        // limiter sets the target at 481: the player hears the instrument
        // unheld, its take keeps the hold, and the audio take sits at the
        // same target.
        let bank = Bank::new(pdc_fx(), None);
        let mut s = Session::default();
        s.master.to = "Phones".into();
        let mut mid = track("m", "master");
        mid.kind = "midi".into();
        mid.effects = "Inst".into();
        mid.arm = true;
        let mut a = track("a", "master");
        a.effects = "Lat10".into();
        a.arm = true;
        s.tracks = vec![mid, a];
        let (master, recs) = pdc_midi_run(&s, &bank, true);
        // The instrument fires on block 5 (frame 1280): heard at once, its
        // take held 381 frames to line up (target 481 - path 100).
        assert!(frame_amp(&master, 1280) > 0.1, "the player hears the instrument unheld");
        assert_eq!(first_peak(&recs["m"]), Some(1280 + 381), "the take keeps the alignment hold");
        assert_eq!(first_peak(&recs["a"]), Some(512 + 481), "the audio take is at the same target");
        // Off: monitor and take together, nothing held.
        let (master_off, recs_off) = pdc_midi_run(&s, &bank, false);
        assert!(frame_amp(&master_off, 1280) > 0.1);
        assert_eq!(first_peak(&recs_off["m"]), Some(1280));
    }

    #[test]
    fn pdc_target_changes_ramp_the_read_head() {
        // A dry track held for a latent one: when the latent chain goes, the
        // hold fades away instead of jumping at the block boundary.
        let bank = Bank::new(pdc_fx(), None);
        let mut s = Session::default();
        s.master.to = "Phones".into();
        s.tracks.push(track("a", "master"));
        let mut b = track("b", "master");
        b.effects = "Lat10".into();
        s.tracks.push(b);
        let mut m = Mixer::new(48_000);
        m.set_pdc(true);
        let raw = vec![0.0f32; 128];
        let mut src = |_: &Track| Some(Block { raw: &raw, ch: 2, mic: false });
        let mut out = |_: &str, _: &[f32]| {};
        let mut rec = |_: &str, _: &[f32]| {};
        for _ in 0..16 {
            m.tick(&s, 64, &bank, &mut src, &mut out, &mut rec);
        }
        assert_eq!(m.pdc_delays.get("a").map(|d| d.lag), Some(481), "settled at the target");
        s.tracks[1].effects.clear();
        m.tick(&s, 64, &bank, &mut src, &mut out, &mut rec);
        let d = m.pdc_delays.get("a").expect("the line stays while it fades");
        assert_eq!((d.lag, d.from), (0, 481), "the read head heads for zero from where it was");
        assert!(d.fade > 0, "the change is a fade, not a step");
        for _ in 0..4 {
            m.tick(&s, 64, &bank, &mut src, &mut out, &mut rec);
        }
        assert!(!m.pdc_delays.contains_key("a"), "once faded out the line is given back");
    }

    #[test]
    fn record_taps_sit_before_manual_delay_on_tracks_returns_and_groups() {
        // Every kind armed at 5 ms of Track Delay: each take must start
        // at the impulse (frame 512), before its own manual delay, the
        // way the track tap already did.
        let f = pdc_fx();
        let mut s = Session::default();
        s.master.to = "Phones".into();
        let mut a = track("a", "master");
        a.arm = true;
        a.delay_ms = 5.0;
        s.tracks.push(a);
        let mut b = track("b", "master");
        b.group = "g".into();
        b.sends.insert("r0".into(), Send { level: 1.0, pre: true, off: false });
        s.tracks.push(b);
        let mut g = grp("g", "master");
        g.arm = true;
        g.delay_ms = 5.0;
        s.groups.push(g);
        let mut r0 = ret("r0", "master");
        r0.arm = true;
        r0.delay_ms = 5.0;
        s.returns.push(r0);
        s.check().unwrap();
        let (_, recs, _) = pdc_run(&s, &f, false, false, "a");
        assert_eq!(first_peak(&recs["a"]), Some(512), "the track tap stays before its manual delay");
        assert_eq!(first_peak(&recs["r0"]), Some(512), "the return tap sits before its manual delay, like tracks");
        assert_eq!(first_peak(&recs["g"]), Some(512), "the group tap sits before its manual delay, like tracks");
    }

    #[test]
    fn an_effects_share_of_the_block_smooths_clamps_and_fades() {
        let mut m = Mixer::new(48_000);
        m.perf_tick = 1;
        // What tick sets for one 256-frame block at 48 kHz: 5.33 ms of real time.
        m.block_ms = 256.0 * 1000.0 / 48_000.0;
        m.note_chain("t1", m.block_ms / 2.0);
        assert!((m.perf_of("t1") - 0.5).abs() < 1e-4, "half the block's time reads as half, {}", m.perf_of("t1"));
        // A second reading inside the same block eases toward the new number.
        m.note_chain("t1", m.block_ms);
        assert!((m.perf_of("t1") - 0.65).abs() < 1e-4, "readings in one block smooth, {}", m.perf_of("t1"));
        // A block that overran reads as the whole budget, never more.
        m.perf_tick = 2;
        m.note_chain("t1", 100.0);
        assert_eq!(m.perf_of("t1"), 1.0);
        // A strip with no reading yet reads nothing.
        assert_eq!(m.perf_of("t9"), 0.0);
        // A chain that stops falls away block by block, then leaves the map.
        for _ in 0..24 {
            m.perf_tick += 1;
            m.perf_decay();
        }
        assert!(m.perf_of("t1") < 0.001, "the share fades out, {}", m.perf_of("t1"));
        assert!(!m.perf.contains_key("t1"), "the faded strip leaves the map");
    }

    #[test]
    fn the_mix_notes_each_strips_effect_time_against_the_block_budget() {
        let f = fx::seed();
        let bank = Bank::new(f, None);
        let mut s = Session::default();
        s.master.to = String::new();
        let mut t = track("ok", "master");
        t.effects = "Voice".into();
        s.tracks.push(t);
        s.tracks.push(track("plain", "master"));
        let mut m = Mixer::new(48_000);
        let raw = vec![0.5f32; 512];
        let mut src = |_: &Track| Some(Block { raw: &raw, ch: 2, mic: false });
        m.tick(&s, 256, &bank, &mut src, &mut |_, _| {}, &mut |_, _| {});
        assert!((m.block_ms - 256.0 * 1000.0 / 48_000.0).abs() < 1e-3, "one block's real time, {} ms", m.block_ms);
        assert!(m.perf.contains_key("ok"), "the chain's time was noted");
        assert!(!m.perf.contains_key("plain"), "a strip with no effects reads nothing");
        assert_eq!(m.perf_of("plain"), 0.0);
    }

    #[test]
    fn a_stuck_chain_goes_silent_instead_of_holding_the_mix() {
        // The hold flag is process-wide; keep the pool tests that drive it
        // (and the pool enabled seam) out until this strip is back.
        let _gate = fx::effects::HOLD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = fx::seed();
        f.chains.push(fx::ChainCfg { name: "Hang".into(), about: String::new(), effects: vec![fx::EffectCfg::new("test-hold", true, "", &[])] });
        let bank = Bank::new(f, None);
        let mut s = Session::default();
        s.master.to = String::new();
        let mut hang = track("hang", "device:Hang");
        hang.effects = "Hang".into();
        s.tracks.push(hang);
        s.tracks.push(track("ok", "device:Ok"));
        let mut m = Mixer::new(48_000);
        m.set_workers(2);
        m.budget = Some(Duration::from_millis(1000));
        let raw = vec![0.5f32; 512];
        let tick = |m: &mut Mixer| {
            let mut got: HashMap<String, f32> = HashMap::new();
            let mut src = |_: &Track| Some(Block { raw: &raw, ch: 2, mic: false });
            let mut out = |d: &str, b: &[f32]| {
                got.insert(d.to_string(), b.iter().fold(0f32, |a, x| a.max(x.abs())));
            };
            let t = Instant::now();
            m.tick(&s, 256, &bank, &mut src, &mut out, &mut |_, _| {});
            (got, t.elapsed())
        };
        fx::effects::HOLD.store(true, Ordering::Release);
        let (got, took) = tick(&mut m);
        // The worker was inside the effect by now, however late it woke.
        let stuck = Instant::now();
        assert!(took < Duration::from_secs(3), "the mix moved on, after {took:?}");
        assert!(got["Hang"] < 1e-6, "the stuck strip plays silence");
        assert_eq!(m.away.len(), 1);
        assert!(!m.chains.contains_key("hang"), "the worker keeps the chain");
        let (got, took) = tick(&mut m);
        assert!(took < Duration::from_millis(250), "the next block does not wait for it, took {took:?}");
        assert!(got["Hang"] < 1e-6 && got["Ok"] > 0.1, "{got:?}");
        assert_eq!(m.skips, 2);

        std::thread::sleep(Duration::from_millis(200));
        let held_ms = stuck.elapsed().as_secs_f32() * 1000.0;
        fx::effects::HOLD.store(false, Ordering::Release);
        let start = Instant::now();
        while !m.away.is_empty() {
            assert!(start.elapsed() < Duration::from_secs(10), "the chain never came back");
            std::thread::sleep(Duration::from_millis(5));
            tick(&mut m);
        }
        assert!(m.chains.contains_key("hang"), "the chain is back in play");
        let (got, _) = tick(&mut m);
        assert!(got["Hang"] > 0.1, "the strip plays again, {got:?}");
        assert_eq!(m.worst_id, "hang");
        assert!(m.worst_ms >= held_ms, "the slow block is on record, {} ms of at least {held_ms} ms", m.worst_ms);
        let mut g = Glitches::default();
        m.note_glitches(&mut g);
        assert_eq!(g.worst_chain, "hang");
        assert!(g.chain_skips >= 2);
        assert!(g.since(&Glitches::default()).contains("on hang"), "{}", g.since(&Glitches::default()));
    }

    fn midi_track(id: &str) -> Track {
        let mut t = track(id, "master");
        t.kind = "midi".into();
        t.from = None;
        t
    }

    #[test]
    fn audio_tracks_keep_their_old_file_shape() {
        let j = serde_json::to_string(&track("mic", "master")).unwrap();
        assert!(!j.contains("kind") && !j.contains("midi_"), "an audio track saves exactly as before: {j}");
        // A file from before MIDI tracks reads as audio.
        let old: Track = serde_json::from_str(r#"{"id":"mic","name":"Mic"}"#).unwrap();
        assert_eq!((old.kind.as_str(), old.midi_from.as_str(), old.midi_channel), ("audio", "", 0));
        assert!(!old.is_midi());
    }

    #[test]
    fn midi_tracks_round_trip() {
        let mut s = Session::default();
        let mut t = midi_track("1-midi");
        t.name = "1 MIDI".into();
        t.midi_from = "Launchkey MIDI".into();
        t.midi_channel = 3;
        s.tracks.push(t);
        s.check().unwrap();
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains(r#""kind":"midi""#) && j.contains(r#""midi_from":"Launchkey MIDI""#) && j.contains(r#""midi_channel":3"#));
        let back: Session = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
        assert!(back.tracks[0].is_midi());
        // The defaults (every port, every channel) stay out of the file.
        s.tracks[0].midi_from.clear();
        s.tracks[0].midi_channel = 0;
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains(r#""kind":"midi""#) && !j.contains("midi_from") && !j.contains("midi_channel"));
    }

    #[test]
    fn checks_catch_bad_midi_tracks() {
        let mut s = Session::default();
        s.tracks.push(midi_track("m"));
        s.check().unwrap();
        s.tracks[0].midi_channel = 17;
        assert!(s.check().is_err(), "channels stop at 16");
        s.tracks[0].midi_channel = 16;
        s.check().unwrap();
        s.tracks[0].from = Some(dev("Mic"));
        assert!(s.check().is_err(), "a MIDI track has no audio input");
        s.tracks[0].from = None;
        s.tracks[0].kind = "video".into();
        assert!(s.check().is_err(), "only audio and midi exist");
        let mut s = Session::default();
        let mut a = track("a", "master");
        a.midi_from = "Keys".into();
        s.tracks.push(a);
        assert!(s.check().is_err(), "an audio track has no MIDI port");
        s.tracks[0].midi_from.clear();
        s.tracks[0].midi_channel = 2;
        assert!(s.check().is_err(), "an audio track has no MIDI channel");
    }

    #[test]
    fn set_picks_the_port_and_channel_of_a_midi_track() {
        let mut s = Session::default();
        s.tracks.push(midi_track("m"));
        s.tracks.push(track("a", "master"));
        let ch = serde_json::json!({"midi_from": "  Keys  ", "midi_channel": 5});
        s.set("m", ch.as_object().unwrap()).unwrap();
        assert_eq!((s.tracks[0].midi_from.as_str(), s.tracks[0].midi_channel), ("Keys", 5));
        let bad = serde_json::json!({"midi_channel": 17});
        assert!(s.set("m", bad.as_object().unwrap()).is_err());
        let bad = serde_json::json!({"midi_channel": -1});
        assert!(s.set("m", bad.as_object().unwrap()).is_err());
        assert_eq!(s.tracks[0].midi_channel, 5, "a refused change leaves it as it was");
        // An audio track refuses them, and the session stays as it was.
        assert!(s.set("a", ch.as_object().unwrap()).is_err());
        assert!(s.tracks[1].midi_from.is_empty());
        // Back to every port and channel.
        let all = serde_json::json!({"midi_from": "", "midi_channel": 0});
        s.set("m", all.as_object().unwrap()).unwrap();
        assert_eq!((s.tracks[0].midi_from.as_str(), s.tracks[0].midi_channel), ("", 0));
    }

    #[test]
    fn the_ports_to_open_come_from_the_midi_tracks() {
        let mut s = Session::default();
        assert!(midi_ports_of(&s).is_empty(), "no MIDI track, no port opened");
        s.tracks.push(track("a", "master"));
        assert!(midi_ports_of(&s).is_empty());
        let mut k = midi_track("k");
        k.midi_from = " Keys ".into();
        s.tracks.push(k);
        s.tracks.push(midi_track("all"));
        let want: std::collections::BTreeSet<String> = ["Keys".to_string(), String::new()].into_iter().collect();
        assert_eq!(midi_ports_of(&s), want);
    }

    #[test]
    fn a_midi_strip_says_what_it_is_waiting_for() {
        let open = vec!["Keys".to_string()];
        let mut t = midi_track("m");
        assert_eq!(midi_status(&t, false, &open, "").0, "waiting");
        assert!(midi_status(&t, false, &open, "").1.contains("No instrument"));
        assert_eq!(midi_status(&t, true, &open, "").0, "live", "every port");
        t.midi_from = "Keys".into();
        assert_eq!(midi_status(&t, true, &open, "").0, "live");
        t.midi_from = "Pads".into();
        let (state, detail) = midi_status(&t, true, &open, "");
        assert_eq!(state, "waiting");
        assert!(detail.contains("Pads"));
        assert_eq!(midi_status(&t, true, &open, "Pads").0, "live", "the buttons' own port is read by the app");
    }

    #[test]
    fn a_midi_track_is_silent_without_notes_and_never_asks_for_audio() {
        let mut s = Session::default();
        s.master.to = "Phones".into();
        let mut m = midi_track("m");
        m.arm = true;
        s.tracks.push(m);
        let bank = Bank::new(fx::seed(), None);
        let mut mixer = Mixer::new(48_000);
        let (mut asked, mut peak, mut recorded) = (false, 0f32, 0usize);
        for _ in 0..3 {
            let mut src = |_: &Track| {
                asked = true;
                None
            };
            let mut out = |_: &str, b: &[f32]| peak = b.iter().fold(peak, |a, x| a.max(x.abs()));
            let mut rec = |_: &str, b: &[f32]| recorded += b.len();
            mixer.tick(&s, 32, &bank, &mut src, &mut out, &mut rec);
        }
        assert!(!asked, "a MIDI track has no audio source");
        assert!(peak < 1e-6, "silence goes through the strip");
        assert_eq!(recorded, 3 * 64, "an armed MIDI track records what its instrument plays");
        // With a chain named it is still silent and finite (no instrument in it).
        s.tracks[0].effects = "Voice".into();
        let mut out = |_: &str, b: &[f32]| peak = b.iter().fold(peak, |a, x| a.max(x.abs()));
        mixer.tick(&s, 32, &bank, &mut |_: &Track| None, &mut out, &mut |_, _| {});
        assert!(peak.is_finite() && peak < 1e-3);
    }
}
