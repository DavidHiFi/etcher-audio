//! What each key shows and does. Two pure functions do all the work:
//! `render` turns Etcher's state into a picture, and `react` turns a press
//! into a list of things to do. Nothing here touches the network, so the
//! fake deck can test every action.

use crate::gfx::{self, Face};
use crate::model::*;
use serde_json::{json, Value};

pub const MIXER_PROFILE: &str = "profiles/EtcherMixer";
pub const TRACK_PROFILE: &str = "profiles/EtcherTrack";
pub const FX_PROFILE: &str = "profiles/EtcherFx";
pub const SLOTS: usize = 12;
/// Send keys on the Track page (the fifth turns into More past five returns).
pub const SEND_KEYS: usize = 5;
pub const LONG_MS: u64 = 500;

/// Everything the keys draw from.
#[derive(Default)]
pub struct Data {
    pub up: bool,
    pub session: Option<Session>,
    pub fx: Option<Fx>,
    pub mixer: Option<Value>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sel {
    Fader,
    Pan,
    Send(usize),
}

/// Where the two mixer pages are pointing.
#[derive(Clone, Debug)]
pub struct Nav {
    pub page: usize,
    pub track: String,
    pub sel: Sel,
    pub send_page: usize,
    /// Which page of the Effects page is showing.
    pub fx_page: usize,
}

impl Default for Nav {
    fn default() -> Self {
        Nav { page: 0, track: String::new(), sel: Sel::Fader, send_page: 0, fx_page: 0 }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ev {
    Down,
    Up,
    /// Released before the long-press time.
    Short,
    /// Held past the long-press time.
    Long,
}

#[derive(Debug, PartialEq)]
pub enum Do {
    Post(&'static str, Value),
    Profile(&'static str),
    Back,
    Sel(Sel),
    Track(String),
    Page(i32),
    SendPage,
    /// Page the Effects page by one (-1 or 1).
    FxPage(i32),
    /// Start the Effects page at its first page.
    FxReset,
    Alert(String),
}

/// How a key reacts to the finger.
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    /// Acts the moment it goes down.
    Instant,
    /// Acts on release; a long hold does something else.
    Timed,
    /// Sends press on down and release on up.
    Hold,
    /// Acts on down, then repeats while held (after 400 ms, every 150 ms).
    Repeat,
}

pub fn mode(action: &str, s: &Value) -> Mode {
    let m = st(s, "mode");
    match action {
        "volume" | "send" if m == "up" || m == "down" => Mode::Repeat,
        "pan" if m == "left" || m == "right" => Mode::Repeat,
        "tkminus" | "tkplus" => Mode::Repeat,
        "trackdelay" if m == "up" || m == "down" => Mode::Repeat,
        "volume" | "pan" | "send" | "mslot" | "tksend" | "tkpan" | "tktile" => Mode::Timed,
        "clip" => Mode::Hold,
        "effect" | "setting" if m == "hold" => Mode::Hold,
        _ => Mode::Instant,
    }
}

/// Keys that work with Etcher closed (they only move between pages).
pub fn works_offline(action: &str) -> bool {
    matches!(action, "back" | "mixer" | "mprev" | "mnext")
}

/// Keys that show which clips are playing. Clips start and stop without the
/// session changing, so these keys need every poll read, not only new ones.
pub fn needs_live(action: &str) -> bool {
    matches!(action, "clip" | "scene" | "stopall")
}

/// What a visible key needs polled: (fx, mixer, meters).
pub fn needs(action: &str) -> (bool, bool, bool) {
    match action {
        "effect" | "setting" | "voicemute" | "bypass" | "fxslot" | "fxprev" | "fxnext" => (true, false, false),
        "appvolume" | "devicevolume" => (false, true, false),
        "mslot" | "tktile" => (false, false, true),
        _ => (false, false, false),
    }
}

fn st<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("").trim()
}

fn num(v: &Value, k: &str, d: f32) -> f32 {
    match &v[k] {
        Value::Number(n) => n.as_f64().map(|x| x as f32).unwrap_or(d),
        Value::String(s) => s.trim().parse().unwrap_or(d),
        _ => d,
    }
}

/// The track a key points at: its own pick, or the one on the Track page.
fn track_for<'a>(action: &str, s: &Value, d: &'a Data, nav: &Nav) -> Option<&'a Track> {
    let ses = d.session.as_ref()?;
    if action.starts_with("tk") || action == "mslot" {
        return ses.track(&nav.track).or_else(|| ses.tracks.first());
    }
    ses.strip(st(s, "track"))
}

fn set_track(id: &str, patch: Value) -> Do {
    let mut b = patch;
    b["track"] = json!(id);
    Do::Post("/app/session/set", b)
}

/// A switch key's body value: "toggle" unless the key is set to on or off.
fn switch(s: &Value) -> Value {
    match st(s, "mode") {
        "on" => json!(true),
        "off" => json!(false),
        _ => json!("toggle"),
    }
}

/// A clip key's slot, or a scene key's row, as Etcher counts it (from 0).
/// The key settings count from 1, the way the clip grid reads.
fn row_of(s: &Value, k: &str) -> usize {
    (num(s, k, 1.0).max(1.0) as usize) - 1
}

/// Etcher holds a strip back at most this long.
pub const DELAY_MAX_MS: f32 = 1000.0;

fn delay_text(ms: f32) -> String {
    format!("{} ms", value_text(ms))
}

/// A clip-only track: clips live on tracks, never on returns.
fn clip_track<'a>(s: &Value, d: &'a Data) -> Option<&'a Track> {
    d.session.as_ref()?.track(st(s, "track"))
}

fn on_off(on: bool) -> (&'static str, &'static str) {
    if on { (gfx::GREEN, "On") } else { (gfx::RED, "Off") }
}

fn meter_frac(peak: f32) -> f32 {
    ((to_db(peak) + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// A track tile: name, fader bar, dB, live level.
fn tile(t: &Track, selected: bool) -> Face {
    let c = if t.mute { gfx::RED } else { gfx::BLUE };
    Face {
        tall: true,
        label: gfx::fit(&t.name, 9),
        label_color: if t.mute { gfx::RED } else { gfx::TEXT },
        value: db_text(t.volume),
        value_color: if t.mute { gfx::RED } else { gfx::TEXT },
        bar: Some((fader_frac(t.volume), c)),
        meter: Some(if t.mute { 0.0 } else { meter_frac(t.peak) }),
        selected,
        ..Default::default()
    }
}

fn pages(d: &Data) -> usize {
    let n = d.session.as_ref().map(|s| s.tracks.len() + 1).unwrap_or(1);
    n.div_ceil(SLOTS).max(1)
}

/// Which returns the send keys show: (first index, has a More key).
/// Up to five returns fit; past that the last key is More and four show.
fn send_window(n: usize, page: usize) -> (usize, bool) {
    if n <= SEND_KEYS { (0, false) } else { ((page % n.div_ceil(SEND_KEYS - 1)) * (SEND_KEYS - 1), true) }
}

/// The effects the Effects page lists for the open track: top level, and one
/// level inside a rack, each with the name the API resolves it by.
fn fx_entries<'a>(d: &'a Data, nav: &Nav) -> Vec<(String, String, &'a Eff)> {
    let (Some(ses), Some(fx)) = (d.session.as_ref(), d.fx.as_ref()) else { return vec![] };
    let Some(t) = ses.strip(&nav.track).or_else(|| ses.tracks.first()) else { return vec![] };
    if t.effects.is_empty() {
        return vec![];
    }
    fx.refs(&t.effects).into_iter().filter(|(depth, ..)| *depth <= 1).map(|(_, r, title, e)| (r, title, e)).collect()
}

fn fx_pages(d: &Data, nav: &Nav) -> usize {
    fx_entries(d, nav).len().div_ceil(SLOTS).max(1)
}

fn glyph_for_param(id: &str, step_down: bool) -> &'static str {
    match id {
        "capture" | "record" => "loop-record",
        "overdub" => "overdub",
        "play" => "play",
        "stop" => "stop",
        "undo" => "undo",
        "clear" => "clear",
        "reverse" => "reverse",
        "speed" if step_down => "speed-down",
        "speed" => "speed-up",
        _ => "setting",
    }
}

fn glyph_for_kind(kind: &str) -> &'static str {
    match kind {
        "looper" => "looper",
        "tape-stop" => "tape-stop",
        "pitch" => "pitch",
        "speaker" => "speakers",
        "phone" => "phone",
        "repeat" => "beat-repeat",
        "equaliser" | "eq8" => "eq",
        "reverb" => "reverb",
        "bitcrush" | "lofi" => "bitcrush",
        "width" => "widener",
        _ => "effect",
    }
}

fn value_text(v: f32) -> String {
    if (v - v.round()).abs() < 0.005 { format!("{}", v.round() as i32) } else { format!("{v:.1}") }
}

/// For a key that keeps its own picture (`"face": "own"`): which of its two
/// states to show. 0 is the normal state (playing, effect on, live), 1 is the
/// other (muted, effect off, bypassed). None means leave the key alone.
pub fn own_state(action: &str, s: &Value, d: &Data, nav: &Nav) -> Option<u8> {
    if !d.up {
        return None;
    }
    let st01 = |on: bool| Some(if on { 0 } else { 1 });
    match action {
        "mute" | "trackon" => track_for(action, s, d, nav).and_then(|t| st01(!t.mute)),
        "solo" => track_for(action, s, d, nav).and_then(|t| st01(t.solo)),
        "arm" => track_for(action, s, d, nav).and_then(|t| st01(t.arm)),
        "monitor" => d.session.as_ref()?.track(st(s, "track")).and_then(|t| st01(t.monitor)),
        "clip" => clip_track(s, d).and_then(|t| st01(t.playing == Some(row_of(s, "slot")))),
        "scene" => d.session.as_ref().and_then(|x| st01(x.row_playing(row_of(s, "row")))),
        "stopall" => {
            let ses = d.session.as_ref()?;
            if st(s, "track").is_empty() { st01(ses.any_playing()) } else { ses.track(st(s, "track")).and_then(|t| st01(t.playing.is_some())) }
        }
        "trackdelay" => track_for(action, s, d, nav).and_then(|t| st01(t.delay_ms > 0.0)),
        "effect" => {
            let fx = d.fx.as_ref()?;
            let on = effect_names(s).iter().filter_map(|n| fx.find(st(s, "chain"), n)).any(|e| e.on);
            st01(on)
        }
        "setting" => {
            let fx = d.fx.as_ref()?;
            let e = fx.find(st(s, "chain"), st(s, "effect"))?;
            let param = st(s, "param");
            // Custom artwork has only two states. Keep showing the saved
            // Play switch independently of the user's separate bypass key.
            let is_switch = e.kind == "plugin" || fx.kinds.get(&e.kind).and_then(|k| k.params.iter().find(|p| p.id == param)).is_some_and(|m| m.kind == "switch");
            if is_switch { st01(fx.param(e, param).unwrap_or(0.0) >= 0.5 && (e.on || e.tape_stop_play(param))) } else { Some(0) }
        }
        "voicemute" => d.fx.as_ref().and_then(|fx| st01(!fx.muted)),
        "bypass" => d.fx.as_ref().and_then(|fx| st01(!fx.bypass)),
        _ => None,
    }
}

/// The picture for one key.
pub fn render(action: &str, s: &Value, d: &Data, nav: &Nav) -> Face {
    let mut f = render_live(action, s, d, nav);
    // Every key can carry its own label ("name") and picture ("glyph").
    let own = st(s, "name");
    if !own.is_empty() && !matches!(action, "mslot" | "tktile" | "tksend" | "tkminus" | "tkplus" | "tkprev" | "tknext" | "mprev" | "mnext") {
        f.label = gfx::fit(own, if f.tall { 9 } else { 11 });
    }
    if let Some(g) = gfx::glyph_name(st(s, "glyph")) {
        f.glyph = g;
    }
    if !d.up && !works_offline(action) {
        f = Face { glyph: f.glyph, tall: false, label: "Etcher off".into(), dim: true, ..Default::default() };
    }
    f
}

fn render_live(action: &str, s: &Value, d: &Data, nav: &Nav) -> Face {
    let blank = |g: &'static str, label: &str| Face { glyph: g, label: gfx::fit(label, 11), glyph_color: gfx::DIM, ..Default::default() };
    match action {
        "back" => Face { glyph: "back", label: "Back".into(), ..Default::default() },
        "mixer" => Face { glyph: "mixer", label: "Mixer".into(), glyph_color: gfx::BLUE, ..Default::default() },
        "window" => Face { glyph: "window", label: "Etcher".into(), ..Default::default() },
        "tkfx" => Face { glyph: "fx", label: "Effects".into(), glyph_color: gfx::MAUVE, ..Default::default() },
        "fxprev" | "fxnext" => {
            let n = fx_pages(d, nav);
            let next = action == "fxnext";
            let can = if next { nav.fx_page + 1 < n } else { nav.fx_page > 0 };
            Face { glyph: if next { "next" } else { "prev" }, label: format!("Page {}/{}", nav.fx_page + 1, n), dim: !can, ..Default::default() }
        }
        "fxslot" => {
            let idx = nav.fx_page * SLOTS + num(s, "i", 0.0) as usize;
            let list = fx_entries(d, nav);
            match list.get(idx) {
                Some((_, title, e)) => {
                    let (c, _) = on_off(e.on);
                    let g = if e.kind == "group" || !e.kids.is_empty() { "effect" } else { glyph_for_kind(&e.kind) };
                    Face { glyph: g, glyph_color: c, label: gfx::fit(title, 10), label_color: if e.on { gfx::TEXT } else { gfx::DIM }, dot: Some(c), ..Default::default() }
                }
                None if idx == 0 => blank("effect", "No effects"),
                None => Face::default(),
            }
        }
        "mprev" | "mnext" => {
            let n = pages(d);
            let next = action == "mnext";
            let can = if next { nav.page + 1 < n } else { nav.page > 0 };
            Face { glyph: if next { "next" } else { "prev" }, label: format!("Page {}/{}", nav.page + 1, n), dim: !can, ..Default::default() }
        }
        "mslot" => {
            let i = nav.page * SLOTS + num(s, "i", 0.0) as usize;
            let Some(ses) = d.session.as_ref() else { return Face::default() };
            match ses.tracks.get(i) {
                Some(t) => tile(t, false),
                None if i == ses.tracks.len() => Face { glyph: "add-track", label: "Add track".into(), glyph_color: gfx::BLUE, ..Default::default() },
                None => Face::default(),
            }
        }
        "tktile" => match track_for(action, s, d, nav) {
            Some(t) => tile(t, nav.sel == Sel::Fader),
            None => blank("track", "No track"),
        },
        "tkpan" => match track_for(action, s, d, nav) {
            Some(t) => Face { glyph: "pan", value: pan_text(t.pan), label: "Pan".into(), selected: nav.sel == Sel::Pan, ..Default::default() },
            None => blank("pan", "Pan"),
        },
        "tkminus" | "tkplus" => {
            let what = match nav.sel {
                Sel::Fader => "Fader".to_string(),
                Sel::Pan => "Pan".to_string(),
                Sel::Send(i) => d.session.as_ref().and_then(|x| x.returns.get(i)).map(|r| r.name.clone()).unwrap_or_default(),
            };
            Face { glyph: if action == "tkplus" { "volume-up" } else { "volume-down" }, label: gfx::fit(&what, 11), ..Default::default() }
        }
        "tkprev" | "tknext" => {
            let ses = d.session.as_ref();
            let pos = ses.and_then(|x| x.tracks.iter().position(|t| t.id == nav.track)).unwrap_or(0);
            let n = ses.map(|x| x.tracks.len()).unwrap_or(0);
            let other = if n == 0 { None } else if action == "tknext" { ses.and_then(|x| x.tracks.get((pos + 1) % n)) } else { ses.and_then(|x| x.tracks.get((pos + n - 1) % n)) };
            Face { glyph: if action == "tknext" { "next" } else { "prev" }, label: other.map(|t| gfx::fit(&t.name, 10)).unwrap_or_default(), ..Default::default() }
        }
        "tksend" => {
            let Some(ses) = d.session.as_ref() else { return Face::default() };
            let slot = num(s, "i", 0.0) as usize;
            let (first, more) = send_window(ses.returns.len(), nav.send_page);
            if more && slot == SEND_KEYS - 1 {
                return Face { glyph: "next", label: "More".into(), ..Default::default() };
            }
            let Some(r) = ses.returns.get(first + slot) else { return Face::default() };
            let t = track_for(action, s, d, nav);
            let snd = t.and_then(|t| t.sends.get(&r.id));
            let (on, level) = match snd {
                Some(x) => (!x.off, x.level),
                None => (false, 0.0),
            };
            Face {
                glyph: "send",
                glyph_color: if on { gfx::GREEN } else { gfx::DIM },
                value: if on { db_text(level) } else { "off".into() },
                value_color: if on { gfx::TEXT } else { gfx::DIM },
                label: gfx::fit(&r.name, 10),
                dot: Some(if on { gfx::GREEN } else { gfx::RED }),
                selected: nav.sel == Sel::Send(first + slot),
                ..Default::default()
            }
        }
        "mute" | "tkmute" => match track_for(action, s, d, nav) {
            Some(t) => Face { glyph: if t.mute { "mute" } else { "unmuted" }, glyph_color: if t.mute { gfx::RED } else { gfx::GREEN }, label: gfx::fit(&t.name, 10), label_color: if t.mute { gfx::RED } else { gfx::TEXT }, dot: Some(if t.mute { gfx::RED } else { gfx::GREEN }), ..Default::default() },
            None => blank("mute", "Pick a track"),
        },
        "solo" | "tksolo" => match track_for(action, s, d, nav) {
            Some(t) => Face { glyph: "solo", glyph_color: if t.solo { gfx::GREEN } else { gfx::DIM }, label: gfx::fit(&t.name, 10), dot: Some(if t.solo { gfx::GREEN } else { gfx::DIM }), ..Default::default() },
            None => blank("solo", "Pick a track"),
        },
        "trackon" => match track_for(action, s, d, nav) {
            Some(t) => {
                let (c, _) = on_off(!t.mute);
                Face { glyph: "power", glyph_color: c, label: gfx::fit(&t.name, 10), dot: Some(c), ..Default::default() }
            }
            None => blank("power", "Pick a track"),
        },
        "volume" => match track_for(action, s, d, nav) {
            Some(t) => {
                let g = match st(s, "mode") {
                    "up" => "volume-up",
                    "down" => "volume-down",
                    _ => "volume-up",
                };
                Face { glyph: g, value: db_text(t.volume), label: gfx::fit(&t.name, 10), ..Default::default() }
            }
            None => blank("volume-up", "Pick a track"),
        },
        "pan" => match track_for(action, s, d, nav) {
            Some(t) => Face { glyph: "pan", value: pan_text(t.pan), label: gfx::fit(&t.name, 10), ..Default::default() },
            None => blank("pan", "Pick a track"),
        },
        "send" => {
            let (Some(ses), Some(t)) = (d.session.as_ref(), track_for(action, s, d, nav)) else { return blank("send", "Pick a track") };
            let Some(r) = ses.ret(st(s, "ret")) else { return blank("send", "Pick a return") };
            let snd = t.sends.get(&r.id);
            let on = snd.is_some_and(|x| !x.off);
            Face {
                glyph: "send",
                glyph_color: if on { gfx::GREEN } else { gfx::DIM },
                value: if on { db_text(snd.map(|x| x.level).unwrap_or(0.0)) } else { "off".into() },
                value_color: if on { gfx::TEXT } else { gfx::DIM },
                label: gfx::fit(&r.name, 10),
                dot: Some(if on { gfx::GREEN } else { gfx::RED }),
                ..Default::default()
            }
        }
        "effect" => {
            let Some(fx) = d.fx.as_ref() else { return Face::default() };
            let (chain, first) = (st(s, "chain"), st(s, "effect"));
            if first.is_empty() {
                return blank("effect", "Pick an effect");
            }
            let names = effect_names(s);
            let found: Vec<&Eff> = names.iter().filter_map(|n| fx.find(chain, n)).collect();
            if found.is_empty() {
                return blank("effect", "Not found");
            }
            let on = found.iter().any(|e| e.on);
            let (c, _) = on_off(on);
            let label = if st(s, "name").is_empty() { fx.title(found[0]) } else { st(s, "name").to_string() };
            Face { glyph: glyph_for_kind(&found[0].kind), glyph_color: c, label: gfx::fit(&label, 10), label_color: if on { gfx::TEXT } else { gfx::DIM }, dot: Some(c), ..Default::default() }
        }
        "setting" => {
            let Some(fx) = d.fx.as_ref() else { return Face::default() };
            let (chain, eff, param) = (st(s, "chain"), st(s, "effect"), st(s, "param"));
            if eff.is_empty() || param.is_empty() {
                return blank("setting", "Pick a setting");
            }
            let Some((e, racks_on)) = fx.find_with_rack(chain, eff) else { return blank("setting", "Not found") };
            let meta = fx.kinds.get(&e.kind).and_then(|k| k.params.iter().find(|p| p.id == param));
            let v = fx.param(e, param).unwrap_or(0.0);
            let down = st(s, "value").starts_with('-');
            let tape = e.tape_stop_play(param);
            let g = if tape { "tape-stop" } else { glyph_for_param(param, down) };
            let label = if !st(s, "name").is_empty() {
                st(s, "name").to_string()
            } else if tape {
                match (st(s, "mode"), st(s, "value")) {
                    ("hold", _) => "Hold Stop",
                    (_, "0") => "Stop",
                    (_, "1") => "Play",
                    _ => "Play/Stop",
                }.to_string()
            } else {
                meta.map(|m| m.label.clone()).filter(|l| !l.is_empty()).unwrap_or_else(|| param.to_string())
            };
            if e.kind == "plugin" || meta.is_some_and(|m| m.kind == "switch") {
                let momentary = matches!(param, "clear" | "undo");
                let bypassed = tape && (!e.on || !racks_on || fx.bypass);
                let on = v >= 0.5 && !momentary && e.on && !bypassed;
                Face {
                    glyph: g,
                    glyph_color: if on { gfx::GREEN } else { gfx::TEXT },
                    label: gfx::fit(&label, 10),
                    dot: if momentary { None } else { Some(if on { gfx::GREEN } else { gfx::DIM }) },
                    dim: bypassed,
                    ..Default::default()
                }
            } else {
                Face { glyph: g, value: value_text(v), label: gfx::fit(&label, 10), ..Default::default() }
            }
        }
        "voicemute" => {
            let Some(fx) = d.fx.as_ref() else { return Face::default() };
            Face { glyph: if fx.muted { "mic-off" } else { "mic" }, glyph_color: if fx.muted { gfx::RED } else { gfx::GREEN }, label: if fx.muted { "Voice muted".into() } else { "Voice live".into() }, dot: Some(if fx.muted { gfx::RED } else { gfx::GREEN }), ..Default::default() }
        }
        "bypass" => {
            let Some(fx) = d.fx.as_ref() else { return Face::default() };
            Face { glyph: "bypass", glyph_color: if fx.bypass { gfx::RED } else { gfx::DIM }, label: if fx.bypass { "Bypass on".into() } else { "Bypass off".into() }, dot: Some(if fx.bypass { gfx::RED } else { gfx::DIM }), ..Default::default() }
        }
        "record" => {
            let rec = d.session.as_ref().is_some_and(|x| x.recording);
            Face { glyph: "record", glyph_color: if rec { gfx::RED } else { gfx::DIM }, label: if rec { "Recording".into() } else { "Record".into() }, dot: if rec { Some(gfx::RED) } else { None }, ..Default::default() }
        }
        "addtrack" => Face { glyph: "add-track", label: gfx::fit(if st(s, "name").is_empty() { "Add track" } else { st(s, "name") }, 11), glyph_color: gfx::BLUE, ..Default::default() },
        "clip" => {
            let t = clip_track(s, d);
            let name = t.map(|t| t.name.clone()).unwrap_or_else(|| "Clip".into());
            // Lit while this key's own slot is the one playing on its track.
            let on = t.is_some_and(|t| t.playing == Some(row_of(s, "slot")));
            Face { glyph: "clip", glyph_color: if on { gfx::GREEN } else { gfx::TEXT }, label: gfx::fit(&name, 10), dot: if on { Some(gfx::GREEN) } else { None }, ..Default::default() }
        }
        "arm" => match track_for(action, s, d, nav) {
            Some(t) => Face { glyph: "arm", glyph_color: if t.arm { gfx::RED } else { gfx::DIM }, value: if t.arm { "Armed".into() } else { String::new() }, value_color: gfx::RED, label: gfx::fit(&t.name, 10), dot: Some(if t.arm { gfx::RED } else { gfx::DIM }), ..Default::default() },
            None => blank("arm", "Pick a track"),
        },
        "monitor" => match d.session.as_ref().and_then(|x| x.track(st(s, "track"))) {
            Some(t) => {
                let c = if t.monitor { gfx::GREEN } else { gfx::DIM };
                Face { glyph: "headphones", glyph_color: c, value: if t.monitor { "In".into() } else { "Off".into() }, value_color: if t.monitor { gfx::TEXT } else { gfx::DIM }, label: gfx::fit(&t.name, 10), dot: Some(c), ..Default::default() }
            }
            None => blank("headphones", "Pick a track"),
        },
        "scene" => {
            let row = row_of(s, "row");
            let ses = d.session.as_ref();
            let name = ses.and_then(|x| x.scenes.get(row)).filter(|n| !n.trim().is_empty()).cloned().unwrap_or_else(|| format!("Scene {}", row + 1));
            let on = ses.is_some_and(|x| x.row_playing(row));
            Face { glyph: "scene", glyph_color: if on { gfx::GREEN } else { gfx::TEXT }, label: gfx::fit(&name, 10), dot: if on { Some(gfx::GREEN) } else { None }, ..Default::default() }
        }
        "stopall" => {
            let ses = d.session.as_ref();
            let (label, on) = if st(s, "track").is_empty() {
                ("Stop all".to_string(), ses.is_some_and(|x| x.any_playing()))
            } else {
                match clip_track(s, d) {
                    Some(t) => (format!("Stop {}", t.name), t.playing.is_some()),
                    None => return blank("stop-all", "Pick a track"),
                }
            };
            // Lit while something it would stop is playing.
            Face { glyph: "stop-all", glyph_color: if on { gfx::RED } else { gfx::DIM }, label: gfx::fit(&label, 10), dot: if on { Some(gfx::GREEN) } else { None }, ..Default::default() }
        }
        "undo" => Face { glyph: "undo", label: "Undo".into(), ..Default::default() },
        "redo" => Face { glyph: "redo", label: "Redo".into(), ..Default::default() },
        "trackdelay" => match track_for(action, s, d, nav) {
            Some(t) => {
                let on = t.delay_ms > 0.0;
                Face { glyph: "delay", glyph_color: if on { gfx::BLUE } else { gfx::DIM }, value: delay_text(t.delay_ms), value_color: if on { gfx::TEXT } else { gfx::DIM }, label: gfx::fit(&t.name, 10), ..Default::default() }
            }
            None => blank("delay", "Pick a track"),
        },
        "appvolume" | "devicevolume" => {
            let (vol, muted, name) = mixer_state(action, s, d);
            let glyph = if action == "appvolume" { "app-volume" } else { "speakers" };
            match vol {
                Some(v) => Face { glyph: if muted { "mute" } else { glyph }, glyph_color: if muted { gfx::RED } else { gfx::TEXT }, value: format!("{}%", (v * 100.0).round() as i32), value_color: if muted { gfx::RED } else { gfx::TEXT }, label: gfx::fit(&name, 10), ..Default::default() },
                None => blank(glyph, if name.is_empty() { "Pick one" } else { "Not playing" }),
            }
        }
        _ => Face { label: action.to_string(), dim: true, ..Default::default() },
    }
}

/// Volume, mute and name of the app or device a key points at.
fn mixer_state(action: &str, s: &Value, d: &Data) -> (Option<f32>, bool, String) {
    let dev = st(s, "device");
    let name_hint = if action == "appvolume" { st(s, "appName") } else { st(s, "deviceName") };
    let Some(m) = d.mixer.as_ref() else { return (None, false, name_hint.to_string()) };
    let Some(dv) = m["devices"].as_array().and_then(|a| a.iter().find(|x| x["id"].as_str() == Some(dev))) else { return (None, false, name_hint.to_string()) };
    if action == "devicevolume" {
        return (dv["volume"].as_f64().map(|x| x as f32), dv["muted"].as_bool().unwrap_or(false), dv["name"].as_str().unwrap_or(name_hint).to_string());
    }
    let key = st(s, "app");
    match dv["apps"].as_array().and_then(|a| a.iter().find(|x| x["key"].as_str() == Some(key))) {
        Some(a) => (a["volume"].as_f64().map(|x| x as f32), a["muted"].as_bool().unwrap_or(false), a["name"].as_str().unwrap_or(name_hint).to_string()),
        None => (None, false, name_hint.to_string()),
    }
}

/// The effect names one key switches: its pick plus any extras.
pub fn effect_names(s: &Value) -> Vec<String> {
    let first = st(s, "effect").to_string();
    let mut v = vec![first.clone()];
    if let Some(a) = s["also"].as_array() {
        v.extend(a.iter().filter_map(|x| x.as_str()).map(|x| x.trim().to_string()).filter(|x| !x.is_empty() && *x != first));
    }
    v.retain(|x| !x.is_empty());
    v
}

fn step_db(g: f32, step: f32) -> f32 {
    let now = to_db(g).max(MIN_DB);
    to_gain((now + step).clamp(MIN_DB, MAX_DB))
}

fn step_pan(p: f32, units: f32) -> f32 {
    ((p * 50.0 + units).round().clamp(-50.0, 50.0)) / 50.0
}

/// A press (or release) turned into things to do.
/// Where Back goes from the page these keys are on: one level up, like a folder.
/// Effects page goes to the track page, track page to the mixer, mixer home.
pub fn back_to<'a>(visible: impl IntoIterator<Item = &'a str>) -> Option<&'static str> {
    let mut up = None;
    for a in visible {
        if a.starts_with("fx") {
            return Some(TRACK_PROFILE);
        }
        if a.starts_with("tk") {
            up = Some(MIXER_PROFILE);
        }
    }
    up
}

pub fn react(action: &str, s: &Value, ev: Ev, d: &Data, nav: &Nav) -> Vec<Do> {
    let ses = d.session.as_ref();
    let track = track_for(action, s, d, nav);
    let need_track = || vec![Do::Alert("Pick a track in the key's settings".into())];
    match (action, ev) {
        ("back", Ev::Down) => vec![Do::Back],
        ("mixer", Ev::Down) => vec![Do::Profile(MIXER_PROFILE)],
        ("window", Ev::Down) => vec![Do::Post("/app/window/show", json!({}))],
        ("mprev", Ev::Down) => vec![Do::Page(-1)],
        ("mnext", Ev::Down) => vec![Do::Page(1)],
        ("mslot", Ev::Short | Ev::Long) => {
            let (Some(ses), i) = (ses, nav.page * SLOTS + num(s, "i", 0.0) as usize) else { return vec![] };
            match ses.tracks.get(i) {
                Some(t) if ev == Ev::Short => vec![Do::Track(t.id.clone()), Do::Profile(TRACK_PROFILE)],
                Some(t) => vec![set_track(&t.id, json!({"mute": "toggle"}))],
                None if i == ses.tracks.len() && ev == Ev::Short => vec![Do::Post("/app/session/add", json!({"kind": "track"}))],
                None => vec![],
            }
        }
        ("tkprev" | "tknext", Ev::Down) => {
            let Some(ses) = ses else { return vec![] };
            let n = ses.tracks.len();
            if n == 0 {
                return vec![];
            }
            let pos = ses.tracks.iter().position(|t| t.id == nav.track).unwrap_or(0);
            let to = if action == "tknext" { (pos + 1) % n } else { (pos + n - 1) % n };
            vec![Do::Track(ses.tracks[to].id.clone())]
        }
        ("tktile", Ev::Short) => vec![Do::Sel(Sel::Fader)],
        ("tkfx", Ev::Down) | ("tktile", Ev::Long) => vec![Do::FxReset, Do::Profile(FX_PROFILE)],
        ("fxprev", Ev::Down) => vec![Do::FxPage(-1)],
        ("fxnext", Ev::Down) => vec![Do::FxPage(1)],
        ("fxslot", Ev::Down) => {
            let idx = nav.fx_page * SLOTS + num(s, "i", 0.0) as usize;
            let (Some(ses), list) = (ses, fx_entries(d, nav)) else { return vec![] };
            let (Some((r, _, _)), Some(t)) = (list.get(idx), ses.strip(&nav.track).or_else(|| ses.tracks.first())) else { return vec![] };
            vec![Do::Post("/app/fx/effect", json!({"chain": t.effects, "effect": r, "on": "toggle"}))]
        }
        ("tkpan", Ev::Short) => vec![Do::Sel(Sel::Pan)],
        ("tkpan", Ev::Long) => track.map(|t| vec![set_track(&t.id, json!({"pan": 0.0}))]).unwrap_or_default(),
        ("tksend", Ev::Short | Ev::Long) => {
            let (Some(ses), Some(t)) = (ses, track) else { return vec![] };
            let slot = num(s, "i", 0.0) as usize;
            let (first, more) = send_window(ses.returns.len(), nav.send_page);
            if more && slot == SEND_KEYS - 1 {
                return if ev == Ev::Short { vec![Do::SendPage] } else { vec![] };
            }
            let Some(r) = ses.returns.get(first + slot) else { return vec![] };
            if ev == Ev::Short {
                vec![Do::Sel(Sel::Send(first + slot))]
            } else {
                vec![send_toggle(t, &r.id)]
            }
        }
        ("tkminus" | "tkplus", Ev::Down | Ev::Short) => {
            let (Some(ses), Some(t)) = (ses, track) else { return vec![] };
            let sign = if action == "tkplus" { 1.0 } else { -1.0 };
            match nav.sel {
                Sel::Fader => vec![set_track(&t.id, json!({"volume": step_db(t.volume, sign)}))],
                Sel::Pan => vec![set_track(&t.id, json!({"pan": step_pan(t.pan, sign * 5.0)}))],
                Sel::Send(i) => match ses.returns.get(i) {
                    Some(r) => {
                        let now = t.sends.get(&r.id).map(|x| x.level).unwrap_or(0.0);
                        vec![set_track(&t.id, json!({"sends": {r.id.clone(): {"level": step_db(now, sign), "off": false}}}))]
                    }
                    None => vec![],
                },
            }
        }
        ("mute" | "tkmute", Ev::Down) => track.map(|t| vec![set_track(&t.id, json!({"mute": "toggle"}))]).unwrap_or_else(need_track),
        ("solo" | "tksolo", Ev::Down) => track.map(|t| vec![set_track(&t.id, json!({"solo": "toggle"}))]).unwrap_or_else(need_track),
        ("trackon", Ev::Down) => track.map(|t| vec![set_track(&t.id, json!({"mute": "toggle"}))]).unwrap_or_else(need_track),
        ("volume", Ev::Short | Ev::Long) => {
            let Some(t) = track else { return need_track() };
            let step = num(s, "step", 1.0).abs().max(0.1);
            let g = if ev == Ev::Long {
                1.0
            } else {
                match st(s, "mode") {
                    "up" => step_db(t.volume, step),
                    "down" => step_db(t.volume, -step),
                    _ => to_gain(num(s, "db", 0.0)),
                }
            };
            vec![set_track(&t.id, json!({"volume": g}))]
        }
        ("pan", Ev::Short | Ev::Long) => {
            let Some(t) = track else { return need_track() };
            let step = num(s, "step", 5.0).abs().max(1.0);
            let p = if ev == Ev::Long {
                0.0
            } else {
                match st(s, "mode") {
                    "left" => step_pan(t.pan, -step),
                    "right" => step_pan(t.pan, step),
                    "centre" | "center" => 0.0,
                    _ => (num(s, "value", 0.0).clamp(-50.0, 50.0)).round() / 50.0,
                }
            };
            vec![set_track(&t.id, json!({"pan": p}))]
        }
        ("send", Ev::Short | Ev::Long) => {
            let (Some(ses), Some(t)) = (ses, track) else { return need_track() };
            let Some(r) = ses.ret(st(s, "ret")) else { return vec![Do::Alert("Pick a return in the key's settings".into())] };
            let now = t.sends.get(&r.id);
            let cur = now.map(|x| x.level).unwrap_or(0.0);
            let step = num(s, "step", 1.0).abs().max(0.1);
            let level = |g: f32| vec![set_track(&t.id, json!({"sends": {r.id.clone(): {"level": g, "off": false}}}))];
            if ev == Ev::Long {
                return level(1.0);
            }
            match st(s, "mode") {
                "set" => level(to_gain(num(s, "level", 0.0))),
                "up" => level(step_db(cur, step)),
                "down" => level(step_db(cur, -step)),
                _ => vec![send_toggle(t, &r.id)],
            }
        }
        ("effect", Ev::Down | Ev::Up) => {
            let names = effect_names(s);
            if names.is_empty() {
                return vec![Do::Alert("Pick an effect in the key's settings".into())];
            }
            let hold = st(s, "mode") == "hold";
            if ev == Ev::Up && !hold {
                return vec![];
            }
            let on = match (st(s, "mode"), ev) {
                ("hold", Ev::Down) | ("on", _) => json!(true),
                ("hold", _) | ("off", _) => json!(false),
                _ => json!("toggle"),
            };
            let mut b = json!({"chain": st(s, "chain"), "on": on});
            if names.len() == 1 {
                b["effect"] = json!(names[0]);
            } else {
                b["effects"] = json!(names);
            }
            vec![Do::Post("/app/fx/effect", b)]
        }
        ("setting", Ev::Down | Ev::Up) => {
            let (chain, eff, param, val) = (st(s, "chain"), st(s, "effect"), st(s, "param"), st(s, "value"));
            let hold = st(s, "mode") == "hold";
            if ev == Ev::Up && !hold {
                return vec![];
            }
            if eff.is_empty() || param.is_empty() {
                return if ev == Ev::Down { vec![Do::Alert("Pick a setting in the key's settings".into())] } else { vec![] };
            }
            let tape_play = d.fx.as_ref()
                .and_then(|fx| fx.find(chain, eff))
                .is_some_and(|effect| effect.tape_stop_play(param));
            let param = if tape_play { "Play" } else { param };
            if hold && tape_play {
                return vec![Do::Post("/app/fx/effect", json!({
                    "chain": chain, "effect": eff, "params": {"Play": if ev == Ev::Down { 0 } else { 1 }}
                }))];
            }
            if hold {
                // Held: the setting's number (1 for a switch) on the press, 0 on the let-go.
                let n = val.parse::<f64>().ok().filter(|n| *n != 0.0 && !val.starts_with(['+', '-'])).unwrap_or(1.0);
                let v = if ev == Ev::Down { json!(n) } else { json!(0) };
                return vec![Do::Post("/app/fx/effect", json!({"chain": chain, "effect": eff, "params": {param: v}}))];
            }
            let v = if val.is_empty() || val == "toggle" { json!("toggle") } else if let Ok(n) = val.parse::<f64>() { if val.starts_with(['+', '-']) { json!(val) } else { json!(n) } } else { json!(val) };
            vec![Do::Post("/app/fx/effect", json!({"chain": chain, "effect": eff, "params": {param: v}}))]
        }
        ("voicemute" | "bypass", Ev::Down) => {
            let path = if action == "bypass" { "/app/fx/bypass" } else { "/app/fx/mute" };
            let b = match st(s, "mode") {
                "on" => json!({"on": true}),
                "off" => json!({"on": false}),
                _ => json!({}),
            };
            vec![Do::Post(path, b)]
        }
        ("record", Ev::Down) => vec![Do::Post(
            "/app/record",
            match st(s, "mode") {
                "on" => json!({"on": true}),
                "off" => json!({"on": false}),
                _ => json!({}),
            },
        )],
        ("addtrack", Ev::Down) => {
            let mut b = json!({"kind": if st(s, "kind") == "return" { "return" } else { "track" }});
            if !st(s, "name").is_empty() {
                b["name"] = json!(st(s, "name"));
            }
            if let Some(dev) = st(s, "source").strip_prefix("device:") {
                b["from"] = json!({"device": dev});
            } else if let Some(p) = st(s, "source").strip_prefix("app:") {
                b["from"] = json!({"process": p});
            }
            vec![Do::Post("/app/session/add", b)]
        }
        ("clip", Ev::Down | Ev::Up) => {
            if st(s, "track").is_empty() {
                return need_track();
            }
            vec![Do::Post(if ev == Ev::Down { "/app/clips/press" } else { "/app/clips/release" }, json!({"track": st(s, "track"), "slot": row_of(s, "slot")}))]
        }
        ("arm", Ev::Down) => track.map(|t| vec![set_track(&t.id, json!({"arm": switch(s)}))]).unwrap_or_else(need_track),
        ("monitor", Ev::Down) => match ses.and_then(|x| x.track(st(s, "track"))) {
            Some(t) => vec![set_track(&t.id, json!({"monitor": switch(s)}))],
            None if ses.is_some_and(|x| x.ret(st(s, "track")).is_some()) => vec![Do::Alert("Monitor works on tracks, not returns".into())],
            None => need_track(),
        },
        ("scene", Ev::Down) => vec![Do::Post("/app/clips/scene", json!({"row": row_of(s, "row")}))],
        ("stopall", Ev::Down) => {
            if st(s, "track").is_empty() {
                return vec![Do::Post("/app/clips/stop", json!({}))];
            }
            match clip_track(s, d) {
                Some(t) => vec![Do::Post("/app/clips/stop", json!({"track": t.id}))],
                None => need_track(),
            }
        }
        ("undo", Ev::Down) => vec![Do::Post("/app/undo", json!({}))],
        ("redo", Ev::Down) => vec![Do::Post("/app/redo", json!({}))],
        ("trackdelay", Ev::Down | Ev::Short) => {
            let Some(t) = track else { return need_track() };
            let ms = num(s, "ms", 10.0).clamp(0.0, DELAY_MAX_MS);
            let step = num(s, "step", 1.0).abs().max(0.1);
            let to = match st(s, "mode") {
                "up" => t.delay_ms + step,
                "down" => t.delay_ms - step,
                "toggle" if t.delay_ms > 0.0 => 0.0,
                _ => ms,
            };
            let to = ((to.clamp(0.0, DELAY_MAX_MS)) * 10.0).round() / 10.0;
            vec![set_track(&t.id, json!({"delay": to}))]
        }
        ("appvolume" | "devicevolume", Ev::Down) => {
            let (vol, muted, _) = mixer_state(action, s, d);
            let mut b = json!({"device": st(s, "device")});
            if action == "appvolume" {
                b["key"] = json!(st(s, "app"));
            }
            let step = num(s, "step", 5.0).abs().max(1.0) / 100.0;
            match st(s, "mode") {
                "mute" => b["muted"] = json!(!muted),
                "set" => b["volume"] = json!((num(s, "value", 50.0) / 100.0).clamp(0.0, 1.0)),
                "down" => b["volume"] = json!((vol.unwrap_or(0.5) - step).clamp(0.0, 1.0)),
                _ => b["volume"] = json!((vol.unwrap_or(0.5) + step).clamp(0.0, 1.0)),
            }
            vec![Do::Post(if action == "appvolume" { "/app/mixer/app" } else { "/app/mixer/device" }, b)]
        }
        _ => vec![],
    }
}

fn send_toggle(t: &Track, ret: &str) -> Do {
    match t.sends.get(ret) {
        Some(_) => set_track(&t.id, json!({"sends": {ret: {"off": "toggle"}}})),
        None => set_track(&t.id, json!({"sends": {ret: {"level": 1.0, "off": false}}})),
    }
}

/// Fix up navigation after a Do that only changes where the pages point.
pub fn navigate(nav: &mut Nav, d: &Data, what: &Do) {
    match what {
        Do::Track(id) => {
            nav.track = id.clone();
            nav.sel = Sel::Fader;
            nav.send_page = 0;
            nav.fx_page = 0;
        }
        Do::FxReset => nav.fx_page = 0,
        Do::FxPage(dir) => {
            let n = fx_pages(d, nav);
            nav.fx_page = (nav.fx_page as i32 + dir).clamp(0, n as i32 - 1) as usize;
        }
        Do::Sel(s) => nav.sel = *s,
        Do::Page(dir) => {
            let n = pages(d);
            nav.page = (nav.page as i32 + dir).clamp(0, n as i32 - 1) as usize;
        }
        Do::SendPage => nav.send_page += 1,
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> Data {
        let ses = Session {
            tracks: vec![Track { id: "t1".into(), name: "Mic".into(), volume: 1.0, ..Default::default() }, Track { id: "t2".into(), name: "Game".into(), volume: 0.5, mute: true, ..Default::default() }],
            returns: vec![Ret { id: "b-hd650".into(), name: "B-HD 650".into(), volume: 1.0, mute: true, ..Default::default() }],
            recording: false,
            ..Default::default()
        };
        Data { up: true, session: Some(ses), ..Default::default() }
    }

    #[test]
    fn volume_up_steps_one_db() {
        let d = data();
        let r = react("volume", &json!({"track": "t1", "mode": "up"}), Ev::Short, &d, &Nav::default());
        let Do::Post(_, b) = &r[0] else { panic!() };
        assert!((to_db(b["volume"].as_f64().unwrap() as f32) - 1.0).abs() < 0.01);
    }

    #[test]
    fn long_press_resets_volume_and_pan() {
        let d = data();
        let r = react("volume", &json!({"track": "t2"}), Ev::Long, &d, &Nav::default());
        assert_eq!(r, vec![Do::Post("/app/session/set", json!({"track": "t2", "volume": 1.0}))]);
        let r = react("pan", &json!({"track": "t2"}), Ev::Long, &d, &Nav::default());
        assert_eq!(r, vec![Do::Post("/app/session/set", json!({"track": "t2", "pan": 0.0}))]);
    }

    #[test]
    fn long_press_does_nothing_on_switches() {
        let d = data();
        assert!(react("mute", &json!({"track": "t1"}), Ev::Long, &d, &Nav::default()).is_empty());
    }

    #[test]
    fn offline_keys_say_so() {
        let d = Data::default();
        assert_eq!(render("mute", &json!({}), &d, &Nav::default()).label, "Etcher off");
        assert_eq!(render("back", &json!({}), &d, &Nav::default()).label, "Back");
    }

    #[test]
    fn slot_past_the_last_track_adds() {
        let d = data();
        let nav = Nav::default();
        let r = react("mslot", &json!({"i": 2}), Ev::Short, &d, &nav);
        assert_eq!(r, vec![Do::Post("/app/session/add", json!({"kind": "track"}))]);
        assert!(react("mslot", &json!({"i": 3}), Ev::Short, &d, &nav).is_empty());
    }

    #[test]
    fn mute_key_can_point_at_a_return() {
        let d = data();
        let s = json!({"track": "B-HD650"});
        let r = react("trackon", &json!({"track": "b-hd650"}), Ev::Down, &d, &Nav::default());
        assert_eq!(r, vec![Do::Post("/app/session/set", json!({"track": "b-hd650", "mute": "toggle"}))]);
        // The id matches whatever the case, and the name works too.
        assert!(d.session.as_ref().unwrap().strip("B-HD 650").is_some());
        assert!(d.session.as_ref().unwrap().strip("T1").is_some());
        assert!(render("trackon", &s, &d, &Nav::default()).label != "Etcher off");
        let r = react("solo", &json!({"track": "b-hd 650"}), Ev::Down, &d, &Nav::default());
        assert_eq!(r, vec![Do::Post("/app/session/set", json!({"track": "b-hd650", "solo": "toggle"}))]);
    }

    #[test]
    fn effect_hold_is_on_down_and_off_up() {
        let d = data();
        let s = json!({"chain": "TLM 103 (Ableton)", "effect": "Censor", "mode": "hold"});
        assert!(mode("effect", &s) == Mode::Hold);
        let down = react("effect", &s, Ev::Down, &d, &Nav::default());
        assert_eq!(down, vec![Do::Post("/app/fx/effect", json!({"chain": "TLM 103 (Ableton)", "effect": "Censor", "on": true}))]);
        let up = react("effect", &s, Ev::Up, &d, &Nav::default());
        assert_eq!(up, vec![Do::Post("/app/fx/effect", json!({"chain": "TLM 103 (Ableton)", "effect": "Censor", "on": false}))]);
        // A plain toggle key ignores the release.
        assert!(react("effect", &json!({"chain": "c", "effect": "e"}), Ev::Up, &d, &Nav::default()).is_empty());
    }

    #[test]
    fn step_keys_repeat_and_set_keys_do_not() {
        assert!(mode("volume", &json!({"mode": "up"})) == Mode::Repeat);
        assert!(mode("pan", &json!({"mode": "right"})) == Mode::Repeat);
        assert!(mode("send", &json!({"mode": "down"})) == Mode::Repeat);
        assert!(mode("tkplus", &json!({})) == Mode::Repeat);
        assert!(mode("volume", &json!({"mode": "set"})) == Mode::Timed);
        assert!(mode("pan", &json!({"mode": "centre"})) == Mode::Timed);
    }

    #[test]
    fn name_overrides_the_label_on_every_action() {
        let d = data();
        for a in ["mute", "solo", "volume", "pan", "send", "effect", "voicemute", "record", "window", "mixer", "arm", "monitor", "scene", "stopall", "undo", "redo", "trackdelay", "clip"] {
            let f = render(a, &json!({"track": "t1", "ret": "b-hd650", "chain": "c", "effect": "e", "name": "Censor"}), &d, &Nav::default());
            assert_eq!(f.label, "Censor", "action {a}");
        }
    }

    #[test]
    fn more_key_appears_past_five_returns() {
        assert_eq!(send_window(5, 0), (0, false));
        assert_eq!(send_window(6, 0), (0, true));
        assert_eq!(send_window(6, 1), (4, true));
        assert_eq!(send_window(9, 2), (8, true));
        assert_eq!(send_window(9, 3), (0, true));
    }

    fn fx_data() -> (Data, Nav) {
        let eff = |label: &str, on: bool| json!({"label": label, "kind": "gate", "on": on});
        let mut effects: Vec<Value> = (1..=14).map(|i| eff(&format!("E{i}"), i % 2 == 0)).collect();
        effects.push(json!({"kind": "group", "label": "Rack", "on": true, "effects": [eff("Inner", false)]}));
        let fx = Fx::parse(&json!({"chains": [{"name": "Chain A", "effects": effects}], "kinds": []}));
        let mut d = data();
        d.session.as_mut().unwrap().tracks[0].effects = "Chain A".into();
        d.fx = Some(fx);
        (d, Nav { track: "t1".into(), ..Nav::default() })
    }

    #[test]
    fn effects_page_pages_and_toggles() {
        let (d, mut nav) = fx_data();
        // 14 effects, the rack and its one inner effect: 16 keys, two pages.
        assert_eq!(fx_entries(&d, &nav).len(), 16);
        assert_eq!(fx_pages(&d, &nav), 2);
        // First page slot 0 is E1, off; its toggle body names the chain and effect.
        let r = react("fxslot", &json!({"i": 0}), Ev::Down, &d, &nav);
        assert_eq!(r, vec![Do::Post("/app/fx/effect", json!({"chain": "Chain A", "effect": "E1", "on": "toggle"}))]);
        assert_eq!(render("fxslot", &json!({"i": 1}), &d, &nav).dot, Some(gfx::GREEN));
        assert_eq!(render("fxslot", &json!({"i": 0}), &d, &nav).dot, Some(gfx::RED));
        // Page two holds the rest, then runs out of keys.
        navigate(&mut nav, &d, &Do::FxPage(1));
        assert_eq!(nav.fx_page, 1);
        // 12 keys a page: page two is E13, E14, the rack, then its inner effect.
        let r = react("fxslot", &json!({"i": 2}), Ev::Down, &d, &nav);
        assert_eq!(r, vec![Do::Post("/app/fx/effect", json!({"chain": "Chain A", "effect": "Rack", "on": "toggle"}))]);
        let r = react("fxslot", &json!({"i": 3}), Ev::Down, &d, &nav);
        assert_eq!(r, vec![Do::Post("/app/fx/effect", json!({"chain": "Chain A", "effect": "Inner", "on": "toggle"}))]);
        assert!(react("fxslot", &json!({"i": 4}), Ev::Down, &d, &nav).is_empty());
        navigate(&mut nav, &d, &Do::FxPage(1));
        assert_eq!(nav.fx_page, 1);
        assert!(react("fxslot", &json!({"i": 0}), Ev::Short, &d, &nav).is_empty());
        navigate(&mut nav, &d, &Do::FxReset);
        assert_eq!(nav.fx_page, 0);
    }

    #[test]
    fn nested_tape_stop_play_holds_and_keeps_explicit_toggle() {
        let (mut d, nav) = fx_data();
        d.fx = Some(Fx::parse(&json!({
            "bypass": true,
            "chains": [{"name": "c", "effects": [
                {"kind": "group", "label": "Outer", "effects": [
                    {"kind": "group", "label": "Inner", "on": true, "effects": [
                        {"kind": "plugin", "name": "kHs Tape Stop", "label": "Tape", "on": false,
                         "params": {"Play": 1}}
                    ]}
                ]}
            ]}]
        })));
        let mut s = json!({"chain": "c", "effect": "Tape", "param": "play", "mode": "hold", "face": "own"});
        for (mode, value, label) in [("hold", "0", "Hold Stop"), ("set", "0", "Stop"), ("set", "1", "Play"), ("toggle", "toggle", "Play/Stop")] {
            let mut key = json!({"chain": "c", "effect": "Tape", "param": "Play", "mode": mode, "value": value});
            assert_eq!(render("setting", &key, &d, &nav).label, label);
            key["name"] = json!("My tape");
            assert_eq!(render("setting", &key, &d, &nav).label, "My tape");
        }
        let key = json!({"chain": "c", "effect": "Tape", "param": "Play"});
        let bypassed = render("setting", &key, &d, &nav);
        assert!(bypassed.dim);
        assert_ne!(bypassed.glyph_color, gfx::GREEN);
        d.fx.as_mut().unwrap().bypass = false;
        assert!(render("setting", &key, &d, &nav).dim);
        d.fx.as_mut().unwrap().chains[0].effects[0].kids[0].kids[0].on = true;
        assert!(render("setting", &key, &d, &nav).dim, "outer rack off");
        d.fx.as_mut().unwrap().chains[0].effects[0].on = true;
        d.fx.as_mut().unwrap().chains[0].effects[0].kids[0].on = false;
        assert!(render("setting", &key, &d, &nav).dim, "inner rack off");
        d.fx.as_mut().unwrap().chains[0].effects[0].kids[0].on = true;
        let playing = render("setting", &key, &d, &nav);
        assert!(!playing.dim);
        assert_eq!(playing.glyph_color, gfx::GREEN);
        d.fx.as_mut().unwrap().bypass = true;
        assert!(render("setting", &key, &d, &nav).dim);
        d.fx.as_mut().unwrap().chains[0].effects[0].kids[0].kids[0].on = false;
        assert!(mode("setting", &s) == Mode::Hold);
        assert_eq!(own_state("setting", &s, &d, &nav), Some(0));
        for (event, value) in [(Ev::Down, 0), (Ev::Up, 1)] {
            assert_eq!(react("setting", &s, event, &d, &nav), vec![
                Do::Post("/app/fx/effect", json!({"chain": "c", "effect": "Tape", "params": {"Play": value}}))
            ]);
        }
        s["mode"] = json!("toggle");
        s["value"] = json!("toggle");
        assert_eq!(react("setting", &s, Ev::Down, &d, &nav), vec![
            Do::Post("/app/fx/effect", json!({"chain": "c", "effect": "Tape", "params": {"Play": "toggle"}}))
        ]);
        assert!(react("setting", &s, Ev::Up, &d, &nav).is_empty());
        d.fx.as_mut().unwrap().chains[0].effects[0].kids[0].kids[0].params.insert("Play".into(), 0.0);
        assert_eq!(own_state("setting", &s, &d, &nav), Some(1));
    }

    #[test]
    fn signed_setting_values_are_steps() {
        let (d, nav) = fx_data();
        for (val, want) in [("+1", json!("+1")), ("-1", json!("-1")), ("0.5", json!(0.5))] {
            let s = json!({"chain": "c", "effect": "Looper", "param": "speed", "value": val});
            let got = react("setting", &s, Ev::Down, &d, &nav);
            assert_eq!(got, vec![Do::Post("/app/fx/effect", json!({"chain": "c", "effect": "Looper", "params": {"speed": want}}))]);
        }
    }

    #[test]
    fn back_goes_up_one_level() {
        assert_eq!(back_to(["back", "tktile", "tkmute"]), Some(MIXER_PROFILE));
        assert_eq!(back_to(["back", "fxslot", "fxnext"]), Some(TRACK_PROFILE));
        assert_eq!(back_to(["back", "mslot", "mnext"]), None);
    }

    #[test]
    fn tile_long_press_and_effects_key_open_the_effects_page() {
        let (d, nav) = fx_data();
        let want = vec![Do::FxReset, Do::Profile(FX_PROFILE)];
        assert_eq!(react("tkfx", &json!({}), Ev::Down, &d, &nav), want);
        assert_eq!(react("tktile", &json!({}), Ev::Long, &d, &nav), want);
    }

    #[test]
    fn own_face_reports_state_only() {
        let (d, nav) = fx_data();
        // t1 is live, t2 is muted.
        assert_eq!(own_state("trackon", &json!({"track": "t1", "face": "own"}), &d, &nav), Some(0));
        assert_eq!(own_state("trackon", &json!({"track": "t2", "face": "own"}), &d, &nav), Some(1));
        assert_eq!(own_state("trackon", &json!({"track": "b-hd650"}), &d, &nav), Some(1));
        let e = |name: &str| json!({"chain": "Chain A", "effect": name});
        assert_eq!(own_state("effect", &e("E2"), &d, &nav), Some(0));
        assert_eq!(own_state("effect", &e("E1"), &d, &nav), Some(1));
        // Keys that have no two states, and an Etcher that is off, leave the key alone.
        assert_eq!(own_state("volume", &json!({"track": "t1"}), &d, &nav), None);
        assert_eq!(own_state("trackon", &json!({"track": "t1"}), &Data::default(), &nav), None);
    }

    /// t1 "Mic" is armed with its monitor off and a 12 ms delay; t2 "Game" is
    /// playing the clip in its second slot; scene rows are named.
    fn live_data() -> Data {
        let mut d = data();
        let ses = d.session.as_mut().unwrap();
        ses.tracks[0].arm = true;
        ses.tracks[0].monitor = false;
        ses.tracks[0].delay_ms = 12.0;
        ses.tracks[1].monitor = true;
        ses.tracks[1].playing = Some(1);
        ses.scenes = vec!["Intro".into(), "Drop".into()];
        d
    }

    #[test]
    fn arm_and_monitor_toggle_like_the_app_page() {
        let d = live_data();
        let n = Nav::default();
        assert_eq!(react("arm", &json!({"track": "t1"}), Ev::Down, &d, &n), vec![Do::Post("/app/session/set", json!({"track": "t1", "arm": "toggle"}))]);
        assert_eq!(react("arm", &json!({"track": "Game", "mode": "on"}), Ev::Down, &d, &n), vec![Do::Post("/app/session/set", json!({"track": "t2", "arm": true}))]);
        assert_eq!(react("monitor", &json!({"track": "t2", "mode": "off"}), Ev::Down, &d, &n), vec![Do::Post("/app/session/set", json!({"track": "t2", "monitor": false}))]);
        assert_eq!(react("monitor", &json!({"track": "t1"}), Ev::Down, &d, &n), vec![Do::Post("/app/session/set", json!({"track": "t1", "monitor": "toggle"}))]);
        // Returns have no monitor; an empty key asks for a track.
        assert!(matches!(react("monitor", &json!({"track": "b-hd650"}), Ev::Down, &d, &n)[0], Do::Alert(_)));
        assert!(matches!(react("arm", &json!({}), Ev::Down, &d, &n)[0], Do::Alert(_)));
        // Lit when armed, lit when monitoring.
        let f = render("arm", &json!({"track": "t1"}), &d, &n);
        assert_eq!((f.dot, f.value.as_str()), (Some(gfx::RED), "Armed"));
        assert_eq!(render("arm", &json!({"track": "t2"}), &d, &n).dot, Some(gfx::DIM));
        assert_eq!(render("monitor", &json!({"track": "t1"}), &d, &n).value, "Off");
        assert_eq!(render("monitor", &json!({"track": "t2"}), &d, &n).value, "In");
        assert_eq!(own_state("arm", &json!({"track": "t1"}), &d, &n), Some(0));
        assert_eq!(own_state("monitor", &json!({"track": "t1"}), &d, &n), Some(1));
    }

    #[test]
    fn clip_scene_and_stop_keys_read_back_what_plays() {
        let d = live_data();
        let n = Nav::default();
        // t2 plays slot 2 (index 1): that clip key is lit, slot 1 is not.
        assert_eq!(render("clip", &json!({"track": "t2", "slot": 2}), &d, &n).dot, Some(gfx::GREEN));
        assert_eq!(render("clip", &json!({"track": "t2", "slot": 1}), &d, &n).dot, None);
        assert_eq!(own_state("clip", &json!({"track": "t2", "slot": 2}), &d, &n), Some(0));
        // Scene keys count rows from 1 and post from 0.
        assert_eq!(react("scene", &json!({"row": 2}), Ev::Down, &d, &n), vec![Do::Post("/app/clips/scene", json!({"row": 1}))]);
        assert_eq!(react("scene", &json!({}), Ev::Down, &d, &n), vec![Do::Post("/app/clips/scene", json!({"row": 0}))]);
        let f = render("scene", &json!({"row": 2}), &d, &n);
        assert_eq!((f.label.as_str(), f.dot), ("Drop", Some(gfx::GREEN)));
        assert_eq!(render("scene", &json!({"row": 5}), &d, &n).label, "Scene 5");
        assert_eq!(own_state("scene", &json!({"row": 1}), &d, &n), Some(1));
        // Stop all, or one track's clip.
        assert_eq!(react("stopall", &json!({}), Ev::Down, &d, &n), vec![Do::Post("/app/clips/stop", json!({}))]);
        assert_eq!(react("stopall", &json!({"track": "Game"}), Ev::Down, &d, &n), vec![Do::Post("/app/clips/stop", json!({"track": "t2"}))]);
        assert_eq!(render("stopall", &json!({}), &d, &n).glyph_color, gfx::RED);
        assert_eq!(render("stopall", &json!({"track": "t1"}), &d, &n).glyph_color, gfx::DIM);
        assert!(needs_live("clip") && needs_live("scene") && needs_live("stopall") && !needs_live("mute"));
    }

    #[test]
    fn undo_and_redo_post_to_their_routes() {
        let d = data();
        let n = Nav::default();
        assert_eq!(react("undo", &json!({}), Ev::Down, &d, &n), vec![Do::Post("/app/undo", json!({}))]);
        assert_eq!(react("redo", &json!({}), Ev::Down, &d, &n), vec![Do::Post("/app/redo", json!({}))]);
    }

    #[test]
    fn track_delay_sets_toggles_and_steps() {
        let d = live_data();
        let n = Nav::default();
        let post = |ms: f64| vec![Do::Post("/app/session/set", json!({"track": "t1", "delay": ms}))];
        assert_eq!(react("trackdelay", &json!({"track": "t1", "ms": 25}), Ev::Down, &d, &n), post(25.0));
        assert_eq!(react("trackdelay", &json!({"track": "t1", "ms": "5000"}), Ev::Down, &d, &n), post(1000.0));
        // Toggle: t1 has 12 ms now, so it goes to none.
        assert_eq!(react("trackdelay", &json!({"track": "t1", "mode": "toggle", "ms": 30}), Ev::Down, &d, &n), post(0.0));
        assert_eq!(react("trackdelay", &json!({"track": "t1", "mode": "up", "step": 5}), Ev::Short, &d, &n), post(17.0));
        assert_eq!(react("trackdelay", &json!({"track": "t1", "mode": "down", "step": 20}), Ev::Short, &d, &n), post(0.0));
        assert!(mode("trackdelay", &json!({"mode": "up"})) == Mode::Repeat);
        assert!(mode("trackdelay", &json!({})) == Mode::Instant);
        assert_eq!(render("trackdelay", &json!({"track": "t1"}), &d, &n).value, "12 ms");
        assert_eq!(render("trackdelay", &json!({"track": "t2"}), &d, &n).value, "0 ms");
    }
}
