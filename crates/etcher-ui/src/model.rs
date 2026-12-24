//! The shapes the engine sends and takes. Unknown fields in a chain step are
//! carried through untouched, so sending a chain back never loses plug-in state.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

fn one() -> f32 {
    1.0
}
/// The engine sends null for a part it has nothing to say about.
fn or_none<'de, D: serde::Deserializer<'de>, T: Deserialize<'de> + Default>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}
fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum Source {
    Device { device: String },
    Process { process: String },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct Send {
    #[serde(default)]
    pub level: f32,
    #[serde(default)]
    pub pre: bool,
    #[serde(default)]
    pub off: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Clip {
    pub name: String,
    pub file: String,
    pub mode: String,
    #[serde(rename = "loop")]
    pub looped: bool,
    pub gain: f32,
    pub color: String,
    pub follow: u8,
    pub follow_count: u8,
    pub follow_chance: u8,
    pub pitch: f32,
    pub warp: bool,
    pub envelope: Vec<EnvPoint>,
}

impl Default for Clip {
    fn default() -> Self {
        Clip {
            name: String::new(),
            file: String::new(),
            mode: "trigger".into(),
            looped: false,
            gain: 1.0,
            color: String::new(),
            follow: 0,
            follow_count: 1,
            follow_chance: 100,
            pitch: 0.0,
            warp: false,
            envelope: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(default)]
pub struct EnvPoint {
    pub t: f32,
    pub v: f32,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(default)]
pub struct AutoPoint {
    pub b: f64,
    pub v: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ArrClip {
    pub id: String,
    pub name: String,
    pub file: String,
    pub start: f64,
    pub len: f64,
    pub offset: f64,
    #[serde(default = "one")]
    pub gain: f32,
    #[serde(default = "yes")]
    pub looped: bool,
    pub color: String,
    pub mute: bool,
}

impl Default for ArrClip {
    fn default() -> Self {
        ArrClip {
            id: String::new(),
            name: String::new(),
            file: String::new(),
            start: 0.0,
            len: 4.0,
            offset: 0.0,
            gain: 1.0,
            looped: true,
            color: String::new(),
            mute: false,
        }
    }
}

/// One strip: a track, a return, a group or Main. Fields a kind lacks stay at rest.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Strip {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub kind: String,
    pub midi_from: String,
    pub midi_channel: u8,
    pub color: String,
    pub icon: String,
    pub from: Option<Source>,
    pub input: String,
    pub mic: Option<bool>,
    pub monitor: bool,
    pub effects: String,
    pub volume: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    pub group: Option<String>,
    pub delay_ms: f32,
    pub arm: bool,
    pub to: String,
    pub sends: BTreeMap<String, Send>,
    pub clips: Vec<Option<Clip>>,
    pub arr: Vec<ArrClip>,
    pub auto_vol: Vec<AutoPoint>,
    pub auto_pan: Vec<AutoPoint>,
    pub collapsed: bool,
}

impl Default for Strip {
    fn default() -> Self {
        Strip {
            id: String::new(),
            name: String::new(),
            width: 0,
            kind: "audio".into(),
            midi_from: String::new(),
            midi_channel: 0,
            color: String::new(),
            icon: String::new(),
            from: None,
            input: String::new(),
            mic: None,
            monitor: true,
            effects: String::new(),
            volume: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
            group: None,
            delay_ms: 0.0,
            arm: false,
            to: "master".into(),
            sends: BTreeMap::new(),
            clips: Vec::new(),
            arr: Vec::new(),
            auto_vol: Vec::new(),
            auto_pan: Vec::new(),
            collapsed: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Scene {
    pub name: String,
    pub color: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ArrLoop {
    pub on: bool,
    pub start: f64,
    pub len: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Session {
    pub version: u32,
    pub tracks: Vec<Strip>,
    pub returns: Vec<Strip>,
    pub groups: Vec<Strip>,
    #[serde(deserialize_with = "main_strip")]
    pub master: Strip,
    pub routing: Value,
    pub scenes: Vec<Scene>,
    pub arr_loop: ArrLoop,
}

pub const MAIN: &str = "master";

impl Default for Session {
    fn default() -> Self {
        Session { version: 0, tracks: vec![], returns: vec![], groups: vec![], master: named(Strip::default()), routing: Value::Null, scenes: vec![], arr_loop: ArrLoop::default() }
    }
}

/// The engine sends Main without an id or a name, since there is only one.
fn main_strip<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Strip, D::Error> {
    Strip::deserialize(d).map(named)
}

fn named(mut s: Strip) -> Strip {
    s.id = MAIN.into();
    if s.name.is_empty() {
        s.name = "Main".into();
    }
    s
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Audio,
    Midi,
    Group,
    Return,
    Main,
}

impl Session {
    pub fn kind(&self, id: &str) -> Option<Kind> {
        if id == MAIN {
            return Some(Kind::Main);
        }
        if let Some(t) = self.tracks.iter().find(|t| t.id == id) {
            return Some(if t.kind == "midi" { Kind::Midi } else { Kind::Audio });
        }
        if self.returns.iter().any(|t| t.id == id) {
            return Some(Kind::Return);
        }
        self.groups.iter().any(|t| t.id == id).then_some(Kind::Group)
    }

    pub fn strip(&self, id: &str) -> Option<&Strip> {
        if id == MAIN {
            return Some(&self.master);
        }
        self.tracks.iter().chain(&self.returns).chain(&self.groups).find(|t| t.id == id)
    }

    pub fn strip_mut(&mut self, id: &str) -> Option<&mut Strip> {
        if id == MAIN {
            return Some(&mut self.master);
        }
        self.tracks.iter_mut().chain(&mut self.returns).chain(&mut self.groups).find(|t| t.id == id)
    }

    /// Tracks in mixer order with each group's strip placed before its first member.
    /// Members of a folded group are left out.
    pub fn shown_tracks(&self) -> Vec<(Kind, &Strip)> {
        let mut out = Vec::with_capacity(self.tracks.len() + self.groups.len());
        let mut seen: Vec<&str> = Vec::new();
        for t in &self.tracks {
            if let Some(g) = t.group.as_deref().and_then(|g| self.groups.iter().find(|x| x.id == g)) {
                if !seen.contains(&g.id.as_str()) {
                    seen.push(&g.id);
                    out.push((Kind::Group, g));
                }
                if g.collapsed {
                    continue;
                }
            }
            out.push((if t.kind == "midi" { Kind::Midi } else { Kind::Audio }, t));
        }
        out
    }

    /// Every strip on screen, left to right.
    pub fn order(&self) -> Vec<String> {
        self.shown_tracks()
            .iter()
            .map(|(_, s)| s.id.clone())
            .chain(self.returns.iter().map(|r| r.id.clone()))
            .chain([MAIN.to_string()])
            .collect()
    }

    pub fn scene_count(&self) -> usize {
        let used = self.tracks.iter().map(|t| t.clips.len()).max().unwrap_or(0);
        self.scenes.len().max(used).max(4)
    }

    pub fn return_letter(&self, id: &str) -> Option<char> {
        self.returns.iter().position(|r| r.id == id).map(letter)
    }

    pub fn name_of<'a>(&'a self, id: &'a str) -> &'a str {
        if id == MAIN { "Main" } else { self.strip(id).map(|s| s.name.as_str()).unwrap_or(id) }
    }
}

pub fn letter(i: usize) -> char {
    (b'A' + (i % 26) as u8) as char
}

/// "B-HD 650" shows as "HD 650" next to its letter B.
pub fn short_return(name: &str) -> &str {
    let mut c = name.chars();
    match (c.next(), c.next()) {
        (Some(a), Some('-' | ' ')) if a.is_ascii_uppercase() && name.len() > 2 => name[2..].trim(),
        _ => name,
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct MacroMap {
    pub step: String,
    pub param: String,
    #[serde(default)]
    pub min: f32,
    #[serde(default)]
    pub max: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Macro {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default)]
    pub value: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maps: Vec<MacroMap>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Step {
    #[serde(default)]
    pub kind: String,
    #[serde(default = "yes")]
    pub on: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, f32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub uid: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Step>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macros: Vec<Macro>,
    /// What an LFO, Envelope Follower or Shaper moves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maps: Vec<MacroMap>,
    /// Anything newer engines add, kept as it came.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Step {
    pub fn is_rack(&self) -> bool {
        self.kind == "group"
    }
    pub fn is_plugin(&self) -> bool {
        self.kind == "plugin" || self.kind == "vst2"
    }
    pub fn title<'a>(&'a self, kinds: &'a [EffectKind]) -> &'a str {
        if !self.label.is_empty() {
            return &self.label;
        }
        if !self.name.is_empty() {
            return &self.name;
        }
        kinds.iter().find(|k| k.id == self.kind).map(|k| k.name.as_str()).unwrap_or(&self.kind)
    }
    pub fn count(&self) -> usize {
        1 + self.effects.iter().map(Step::count).sum::<usize>()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Chain {
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub effects: Vec<Step>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Chain {
    pub fn at(&self, path: &[usize]) -> Option<&Step> {
        let (first, rest) = path.split_first()?;
        let mut s = self.effects.get(*first)?;
        for i in rest {
            s = s.effects.get(*i)?;
        }
        Some(s)
    }
    pub fn at_mut(&mut self, path: &[usize]) -> Option<&mut Step> {
        let (first, rest) = path.split_first()?;
        let mut s = self.effects.get_mut(*first)?;
        for i in rest {
            s = s.effects.get_mut(*i)?;
        }
        Some(s)
    }
    pub fn list_mut(&mut self, path: &[usize]) -> Option<&mut Vec<Step>> {
        if path.is_empty() { Some(&mut self.effects) } else { self.at_mut(path).map(|s| &mut s.effects) }
    }

    /// Lifts the step at `from` out and puts it before position `index` of the list at `to`.
    /// Positions are counted as they stand before the move. False when it would put a rack
    /// inside itself, or change nothing.
    pub fn move_step(&mut self, from: &[usize], to: &[usize], index: usize) -> bool {
        let Some((&last, parent)) = from.split_last() else { return false };
        if to.starts_with(from) || self.at(from).is_none() {
            return false;
        }
        if to == parent && (index == last || index == last + 1) {
            return false;
        }
        let mut to = to.to_vec();
        let mut index = index;
        if to == parent {
            if index > last {
                index -= 1;
            }
        } else if to.len() > parent.len() && to.starts_with(parent) && to[parent.len()] > last {
            to[parent.len()] -= 1;
        }
        let step = self.list_mut(parent).unwrap().remove(last);
        let list = self.list_mut(&to).expect("the target list was checked");
        let at = index.min(list.len());
        list.insert(at, step);
        true
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Param {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub def: f32,
    pub unit: String,
    pub help: String,
    pub choices: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(from = "SentKind")]
pub struct EffectKind {
    pub id: String,
    pub name: String,
    pub group: String,
    pub about: String,
    pub params: Vec<Param>,
}

/// How an effect arrives. One made of many equal bands sends only its first and how many there are.
#[derive(Deserialize, Default)]
#[serde(default)]
struct SentKind {
    id: String,
    name: String,
    group: String,
    about: String,
    params: Vec<Param>,
    repeat: usize,
}

impl From<SentKind> for EffectKind {
    fn from(k: SentKind) -> Self {
        let mut params = k.params;
        if k.repeat > 1 {
            let rest = params.split_off(params.iter().take_while(|p| p.id.starts_with("b1")).count());
            let first = std::mem::replace(&mut params, Vec::with_capacity(1000));
            for n in 1..=k.repeat.min(1000) {
                let word = |s: &str| s.replacen("Band 1", &format!("Band {n}"), 1).replacen("band 1", &format!("band {n}"), 1);
                params.extend(first.iter().map(|p| Param { id: format!("b{n}{}", &p.id[2..]), label: word(&p.label), help: word(&p.help), ..p.clone() }));
            }
            params.extend(rest);
        }
        EffectKind { id: k.id, name: k.name, group: k.group, about: k.about, params }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Preset {
    pub key: String,
    pub name: String,
    pub about: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Fx {
    pub active: String,
    pub bypass: bool,
    pub muted: bool,
    pub fx_rev: u64,
    pub chains: Vec<Chain>,
    pub kinds: Vec<EffectKind>,
    pub presets: Vec<Preset>,
}

impl Fx {
    pub fn chain(&self, name: &str) -> Option<&Chain> {
        (!name.is_empty()).then(|| self.chains.iter().find(|c| c.name == name)).flatten()
    }
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct LivePlugin {
    pub chain: String,
    pub path: Vec<usize>,
    pub name: String,
    pub editor: bool,
    pub loaded: bool,
    pub loading: bool,
    pub failed: bool,
    pub error: String,
    pub warning: String,
    pub latency: u32,
    pub params: u32,
    pub rate: f32,
    /// Share of one block's time, 0 to 1. Only newer engines send it.
    pub cost: Option<f32>,
    pub parked: Option<bool>,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct PluginInfo {
    pub name: String,
    pub vendor: String,
    pub category: String,
    pub uid: String,
    pub path: String,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Plugins {
    pub error: Option<String>,
    pub scanning: bool,
    pub live: Vec<LivePlugin>,
    pub plugins: Vec<PluginInfo>,
    pub vst2: Vst2,
}

/// The older plug-in format, which the engine lists apart.
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Vst2 {
    pub error: Option<String>,
    pub scanning: bool,
    pub live: Vec<LivePlugin>,
    pub plugins: Vec<PluginInfo>,
}

impl Plugins {
    pub fn live_at(&self, chain: &str, path: &[usize]) -> Option<&LivePlugin> {
        self.live.iter().chain(&self.vst2.live).find(|l| l.chain == chain && l.path == path)
    }

    pub fn busy(&self) -> bool {
        self.scanning || self.vst2.scanning
    }
}

impl PluginInfo {
    pub fn is_instrument(&self) -> bool {
        let c = self.category.to_lowercase();
        c.contains("instrument") || c.contains("synth")
    }
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct LiveStrip {
    pub id: String,
    pub comp_ms: f32,
    pub detail: String,
    pub perf: f32,
    pub state: String,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Live {
    pub block: u32,
    pub clock: String,
    pub delay_ms: f32,
    pub glitches: Glitches,
    pub rate: u32,
    pub strips: Vec<LiveStrip>,
}

/// What went wrong since the engine started. Only the kinds anyone can hear.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Glitches {
    pub in_gaps: u64,
    pub asio_in_drops: u64,
    pub out_underruns: u64,
    pub chain_skips: u64,
}

impl Glitches {
    pub fn heard(&self) -> u64 {
        self.in_gaps + self.asio_in_drops + self.out_underruns + self.chain_skips
    }
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct SessionView {
    pub session: Session,
    pub running: bool,
    pub recording: bool,
    pub error: Option<String>,
    pub live: Live,
    pub rev: u64,
    pub message: Option<String>,
    pub id: Option<String>,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub flow: String,
    pub channels: u16,
    pub rate: u32,
    pub default: bool,
    pub etcher: bool,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct PathName {
    pub name: String,
    pub first: u16,
    pub count: u16,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Paths {
    pub inputs: Vec<PathName>,
    pub outputs: Vec<PathName>,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Devices {
    #[serde(deserialize_with = "or_none")]
    pub asio_device: String,
    #[serde(deserialize_with = "or_none")]
    pub asio_drivers: Vec<String>,
    #[serde(deserialize_with = "or_none")]
    pub devices: Vec<Device>,
    /// Null when no audio interface is in use.
    #[serde(deserialize_with = "or_none")]
    pub paths: Paths,
}

/// A device Etcher itself makes in Windows, as the device host reports it.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct OwnDevice {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub attached: bool,
    pub endpoint_id: String,
    pub channels: u16,
    pub rate: u32,
    pub xruns: u64,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct HostState {
    pub driver: String,
    /// What is being done to the driver right now, if anything.
    pub setup: Option<String>,
    /// Why the last change to the driver failed.
    pub error: Option<String>,
    pub devices: Vec<OwnDevice>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Program {
    pub pid: u32,
    pub exe: String,
    pub name: String,
    pub icon_png_base64: Option<String>,
    pub output_device: Option<String>,
    pub input_device: Option<String>,
}

/// One push of the meter stream.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeterFrame {
    pub running: bool,
    pub sig: String,
    pub fx_rev: u64,
    pub strips: Vec<MeterStrip>,
    pub screens: Vec<Screen>,
    pub moves: Vec<Move>,
}

/// Where an LFO, Envelope Follower or Shaper stands, from 0 to 1.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Move {
    pub chain: String,
    pub step: String,
    pub value: f32,
    pub phase: f32,
}

/// What a Spectrum or Tuner shows right now.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Screen {
    pub chain: String,
    pub step: String,
    #[serde(flatten)]
    pub shot: etcher_fx::measure::Shot,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeterStrip {
    pub id: String,
    pub peak: [f32; 2],
    pub reduction: f32,
    pub slot: i64,
    pub pos: f32,
    pub perf: f32,
    /// Loudness in LUFS; -70 is silence.
    pub loud: f32,
}

impl MeterFrame {
    pub fn parse(text: &str) -> Option<MeterFrame> {
        let v: Value = serde_json::from_str(text).ok()?;
        let n = |x: &Value| x.as_f64().unwrap_or(0.0) as f32;
        Some(MeterFrame {
            running: v["running"].as_bool()?,
            sig: v["sig"].as_str().unwrap_or("").into(),
            fx_rev: v["fx_rev"].as_u64().unwrap_or(0),
            strips: v["strips"]
                .as_array()?
                .iter()
                .map(|s| MeterStrip {
                    id: s[0].as_str().unwrap_or("").into(),
                    peak: [n(&s[1]), n(&s[2])],
                    reduction: n(&s[3]),
                    slot: s[4].as_i64().unwrap_or(-1),
                    pos: n(&s[5]),
                    perf: n(&s[6]),
                    loud: s[7].as_f64().unwrap_or(-70.0) as f32,
                })
                .collect(),
            screens: v["screens"].as_array().into_iter().flatten().filter_map(|s| Screen::deserialize(s).ok()).collect(),
            moves: v["moves"].as_array().into_iter().flatten().filter_map(|s| Move::deserialize(s).ok()).collect(),
        })
    }
}

// ---- levels ----

pub fn db(gain: f32) -> f32 {
    if gain <= 0.001 { -60.0 } else { 20.0 * gain.log10() }
}

pub fn gain(db: f32) -> f32 {
    if db <= -59.95 { 0.0 } else { 10f32.powf(db / 20.0) }
}

pub fn db_text(db: f32) -> String {
    if db <= -59.9 {
        "-inf".into()
    } else if db.abs() < 0.05 {
        "0.0".into()
    } else {
        format!("{db:.1}")
    }
}

/// Fader travel for a level: 0 at -60 dB, 1 at the top. The top is +12 dB (gain 4).
pub const FADER_TOP: f32 = 12.0;

pub fn fader_pos(db: f32) -> f32 {
    ((db + 60.0) / (60.0 + FADER_TOP)).clamp(0.0, 1.0).powf(1.6)
}

pub fn fader_db(pos: f32) -> f32 {
    pos.clamp(0.0, 1.0).powf(1.0 / 1.6) * (60.0 + FADER_TOP) - 60.0
}

pub fn pan_text(p: f32) -> String {
    let n = (p * 50.0).round() as i32;
    match n {
        0 => "C".into(),
        n if n < 0 => format!("{}L", -n),
        n => format!("{n}R"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chain(names: &[&str]) -> Chain {
        Chain { name: "c".into(), effects: names.iter().map(|n| Step { id: n.to_string(), kind: "gate".into(), ..Default::default() }).collect(), ..Default::default() }
    }
    fn ids(l: &[Step]) -> Vec<&str> {
        l.iter().map(|s| s.id.as_str()).collect()
    }

    #[test]
    fn a_pc_without_an_audio_interface_still_lists_its_devices() {
        let d: Devices = serde_json::from_value(json!({"asio_device": null, "asio_drivers": [], "paths": null, "devices": [{"id": "a", "name": "Speakers"}]})).unwrap();
        assert_eq!((d.devices.len(), d.paths.outputs.len(), d.asio_device.as_str()), (1, 0, ""));
    }

    #[test]
    fn steps_move_along_a_chain() {
        let mut c = chain(&["a", "b", "c", "d"]);
        assert!(c.move_step(&[0], &[], 3));
        assert_eq!(ids(&c.effects), ["b", "c", "a", "d"]);
        assert!(c.move_step(&[3], &[], 0));
        assert_eq!(ids(&c.effects), ["d", "b", "c", "a"]);
        assert!(!c.move_step(&[1], &[], 1));
        assert!(!c.move_step(&[1], &[], 2));
    }

    #[test]
    fn steps_move_in_and_out_of_racks() {
        let mut c = chain(&["a", "rack", "z"]);
        c.effects[1].kind = "group".into();
        c.effects[1].effects = chain(&["x", "y"]).effects;
        assert!(c.move_step(&[0], &[1], 1));
        assert_eq!(ids(&c.effects), ["rack", "z"]);
        assert_eq!(ids(&c.effects[0].effects), ["x", "a", "y"]);
        assert!(c.move_step(&[0, 2], &[], 1));
        assert_eq!(ids(&c.effects), ["rack", "y", "z"]);
        assert!(!c.move_step(&[0], &[0], 0), "a rack cannot go inside itself");
    }

    #[test]
    fn unknown_step_fields_survive_a_round_trip() {
        let v = json!({"name":"c","about":"","effects":[{"kind":"plugin","on":true,"uid":"AB","name":"X","state":"blob","ctrl":"more","sc_post":true,"future":[1,2]}]});
        let c: Chain = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(serde_json::to_value(&c).unwrap(), v);
    }

    #[test]
    fn levels_convert_both_ways() {
        for d in [-60.0f32, -30.0, -6.0, 0.0, 6.0, 12.0] {
            assert!((fader_db(fader_pos(d)) - d).abs() < 0.01);
            assert!((db(gain(d)) - d).abs() < 0.1);
        }
        assert_eq!(db_text(-60.0), "-inf");
        assert_eq!(pan_text(-0.5), "25L");
    }

    /// The shape a running engine really sends, with made-up names.
    #[test]
    fn a_real_engines_answer_is_read() {
        let v = json!({
            "chains": ["Voice"], "error": null, "file": "x", "names": {"a": "b"}, "rec_dir": "x", "rev": 4, "running": true, "since_s": 9,
            "live": {
                "arr": {"beat": 0.0, "marker": 0.0, "playing": false}, "block": 256, "clock": "Out 1/2", "delay_ms": 21.3, "files": [],
                "glitches": {"asio_in_drops": 1, "blocks_in_hand": 2, "chain_skips": 4, "in_drops": 90, "in_gaps": 8, "late_starts": 100, "out_underruns": 16, "worst_chain": "Voice", "worst_pass_ms": 4.5},
                "in_wait_ms": 1.0, "ports": [{"channels": 2, "detail": "", "device": "Out", "dir": "out", "name": "Out 1/2", "rate": 48000, "state": "live"}],
                "rate": 48000, "recording": false,
                "strips": [{"comp_ms": 0.0, "detail": "", "fx": null, "id": "a", "loud": -20.0, "peak": [0.1, 0.1], "perf": 0.1, "state": "live"}]
            },
            "session": {
                "arr_loop": {"len": 16.0, "on": false, "start": 0.0}, "version": 2, "returns": [],
                "master": {"arm": false, "mute": false, "to": "default", "volume": 1.0},
                "tracks": [{"arm": false, "effects": "Voice", "from": {"device": "Mic"}, "id": "a", "mic": true, "monitor": false, "mute": false, "name": "Mic", "sends": {}, "solo": false, "to": "master", "volume": 1.0}]
            }
        });
        let s: SessionView = serde_json::from_value(v).unwrap();
        assert_eq!(s.live.glitches.heard(), 1 + 4 + 8 + 16);
        assert_eq!(s.session.tracks[0].name, "Mic");
        let named = |s: &Session| s.order().iter().all(|id| s.strip(id).is_some_and(|t| &t.id == id && !t.name.is_empty()));
        assert!(named(&s.session));
        assert!(named(&Session::default()));
    }

    #[test]
    fn meter_lines_parse() {
        let m = MeterFrame::parse(r#"{"fx_rev":3,"running":true,"sig":"9","strips":[["tlm",0.5,0.25,1.5,-1,0.0,0.02]]}"#).unwrap();
        assert_eq!(m.strips[0].peak, [0.5, 0.25]);
        assert_eq!(m.strips[0].slot, -1);
        assert!(MeterFrame::parse("nonsense").is_none());
    }

    #[test]
    fn return_names_drop_their_letter() {
        assert_eq!(short_return("B-HD 650"), "HD 650");
        assert_eq!(short_return("Reverb"), "Reverb");
    }
}
