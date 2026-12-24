//! MIDI buttons: listens on one MIDI port (the Stream Deck's) and turns notes
//! or controller presses into app actions, the way Ableton's MIDI map did.
//! It also sends each button's state back out on a second port, so the
//! Stream Deck keys light up the way they did with Ableton.
//!
//! The button list lives in midi.json beside the other files. It is read
//! again whenever the file changes, so edits apply without a restart.

use crate::fx::{catalogue, EffectCfg};
use crate::serve::{self, App};
use crate::session::Session;
use crate::{applog, settings};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct MidiCfg {
    /// The port to listen on, like "Mackie2Daw". An exact name wins, then
    /// any port whose name holds it.
    #[serde(default)]
    pub port: String,
    /// The port that carries button lights back, like "Daw2Mackie". Empty
    /// means the mirror of `port` ("Mackie2Daw" lights on "Daw2Mackie").
    #[serde(default)]
    pub feedback: String,
    /// 1 to 16; 0 listens on every channel. A button's own channel wins.
    #[serde(default)]
    pub channel: u8,
    #[serde(default)]
    pub map: Vec<Bind>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct Bind {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cc: Option<u8>,
    /// 1 to 16, when this button is on a different channel from the rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    #[serde(default)]
    pub label: String,
    /// What the button does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    /// Older form: app calls to make, in order, like
    /// {"path": "/app/fx/mute", "body": {}}. These buttons have no light.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<Call>,
    /// A knob, not a button: the control's 0 to 127 moves the setting from the
    /// first number to the second, like a range on an Ableton knob. For a
    /// "param" or "level" target; the setting in `calls` moves with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[f32; 2]>,
    /// Works only while held: switches on at the press and off again at the
    /// release, like a stutter or a talk button. For switch targets only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold: bool,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct Call {
    pub path: String,
    #[serde(default)]
    pub body: Value,
}

/// One button's job. Every switch toggles unless `value` says which way.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "do", rename_all = "lowercase")]
pub enum Target {
    /// A track or return's mute, solo, record arm, or "on" (not muted).
    Strip {
        strip: String,
        what: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<bool>,
    },
    /// One effect, group or plugin on or off.
    Effect {
        chain: String,
        effect: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<bool>,
    },
    /// Several effects together: toggled, all go off if any was on.
    Effects { chain: String, effects: Vec<String> },
    /// One setting: a number, "toggle", or a step like "+12".
    Param { chain: String, effect: String, param: String, value: Value },
    /// A track or return's "volume", "pan" or "send:<return>", for a knob or
    /// a slider. Levels run along the fader's travel, 0 (silent) to 1 (+12 dB);
    /// pan runs -1 (left) to 1 (right). Pressed as a button it goes back to
    /// its usual place.
    Level { strip: String, what: String },
    /// The voice mute (every effect chain silent).
    Mute,
    /// Every effect bypassed.
    Bypass,
    /// Recording on the armed strips.
    Record,
}

/// The top of the fader, in dB. The interface's faders use the same curve.
const FADER_TOP: f32 = 12.0;

/// The linear level at a place on the fader: 0 is silent, 1 is +12 dB.
fn fader_gain(pos: f32) -> f32 {
    let db = pos.clamp(0.0, 1.0).powf(1.0 / 1.6) * (60.0 + FADER_TOP) - 60.0;
    if db <= -59.95 { 0.0 } else { 10f32.powf(db / 20.0) }
}

/// The call that puts a level or pan at `v`.
fn level_call(strip: &str, what: &str, v: f32) -> (&'static str, Value) {
    let body = match what.split_once(':') {
        Some(("send", to)) => json!({ "strip": strip, "sends": { to: { "level": fader_gain(v) } } }),
        _ if what == "pan" => json!({ "strip": strip, "pan": v.clamp(-1.0, 1.0) }),
        _ => json!({ "strip": strip, what: fader_gain(v) }),
    };
    ("/app/session/set", body)
}

impl Target {
    /// The app call that does this.
    pub fn call(&self) -> (&'static str, Value) {
        let sw = |v: &Option<bool>| v.map(Value::Bool).unwrap_or_else(|| json!("toggle"));
        match self {
            Target::Strip { strip, what, value } => {
                let w = what.to_lowercase();
                if w == "on" {
                    let v = value.map(|b| Value::Bool(!b)).unwrap_or_else(|| json!("toggle"));
                    ("/app/session/set", json!({ "strip": strip, "mute": v }))
                } else {
                    ("/app/session/set", json!({ "strip": strip, w: sw(value) }))
                }
            }
            Target::Effect { chain, effect, value } => ("/app/fx/effect", json!({ "chain": chain, "effect": effect, "on": sw(value) })),
            Target::Effects { chain, effects } => ("/app/fx/effect", json!({ "chain": chain, "effects": effects, "on": "toggle" })),
            Target::Param { chain, effect, param, value } => ("/app/fx/effect", json!({ "chain": chain, "effect": effect, "params": { param: value } })),
            Target::Level { strip, what } => match what.split_once(':') {
                Some(("send", to)) => ("/app/session/set", json!({ "strip": strip, "sends": { to: { "level": 0.0 } } })),
                _ => ("/app/session/set", json!({ "strip": strip, what: if what == "pan" { 0.0 } else { 1.0 } })),
            },
            Target::Mute => ("/app/fx/mute", json!({})),
            Target::Bypass => ("/app/fx/bypass", json!({})),
            Target::Record => ("/app/record", json!({ "on": "toggle" })),
        }
    }

    /// The call for a held button: switch on at the press, off at the
    /// release. A setting goes to its number (1 when it has none) and back
    /// to 0. None for targets that only toggle.
    pub fn call_held(&self, on: bool) -> Option<(&'static str, Value)> {
        let t = match self {
            Target::Strip { strip, what, .. } => Target::Strip { strip: strip.clone(), what: what.clone(), value: Some(on) },
            Target::Effect { chain, effect, .. } => Target::Effect { chain: chain.clone(), effect: effect.clone(), value: Some(on) },
            Target::Effects { chain, effects } => {
                return Some(("/app/fx/effect", json!({ "chain": chain, "effects": effects, "on": on })));
            }
            Target::Param { chain, effect, param, value } => {
                let v = if !on { json!(0) } else if value.is_number() && value.as_f64() != Some(0.0) { value.clone() } else { json!(1) };
                Target::Param { chain: chain.clone(), effect: effect.clone(), param: param.clone(), value: v }
            }
            Target::Record => return Some(("/app/record", json!({ "on": on }))),
            Target::Mute | Target::Bypass | Target::Level { .. } => return None,
        };
        Some(t.call())
    }
}

// ---------------------------------------------------------------- status

static STATUS: Mutex<String> = Mutex::new(String::new());
static FB_STATUS: Mutex<String> = Mutex::new(String::new());

fn put(m: &Mutex<String>, s: impl Into<String>) {
    let s = s.into();
    let mut g = m.lock().unwrap();
    if *g != s {
        applog::info("midi", s.clone());
        *g = s;
    }
}

fn get(m: &Mutex<String>) -> String {
    let s = m.lock().unwrap().clone();
    if s.is_empty() { "off".into() } else { s }
}

/// What the MIDI listener is doing, for the state view.
pub fn status() -> String {
    get(&STATUS)
}

/// What the light sender is doing.
pub fn feedback_status() -> String {
    get(&FB_STATUS)
}

// ---------------------------------------------------------------- the file

pub fn path() -> PathBuf {
    settings::dir().join("midi.json")
}

static CACHE: Mutex<Option<(SystemTime, MidiCfg)>> = Mutex::new(None);

/// The button list, read again only when the file changed.
pub fn load() -> Option<MidiCfg> {
    let p = path();
    let when = std::fs::metadata(&p).and_then(|m| m.modified()).ok()?;
    let mut g = CACHE.lock().unwrap();
    if let Some((t, c)) = g.as_ref() {
        if *t == when {
            return Some(c.clone());
        }
    }
    let raw = std::fs::read_to_string(&p).ok()?;
    match serde_json::from_str::<MidiCfg>(&raw) {
        Ok(c) => {
            *g = Some((when, c.clone()));
            Some(c)
        }
        Err(e) => {
            put(&STATUS, format!("midi.json is not valid: {e}"));
            None
        }
    }
}

/// Save a new button list. The previous file is kept as midi.json.bak.
pub fn save(cfg: &MidiCfg) -> Result<(), String> {
    for b in &cfg.map {
        if b.note.is_none() && b.cc.is_none() {
            return Err(format!("\"{}\" needs a note or a controller number", b.label));
        }
        if b.channel.is_some_and(|c| !(1..=16).contains(&c)) {
            return Err(format!("\"{}\": channels run 1 to 16", b.label));
        }
    }
    let p = path();
    if p.exists() {
        let _ = std::fs::copy(&p, p.with_extension("json.bak"));
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())?;
    nudge();
    Ok(())
}

// ---------------------------------------------------------------- presses

/// A press: note on with a velocity, or a controller at 64 or more.
/// Returns (channel 1-16, is_note, number).
pub fn press(msg: &[u8]) -> Option<(u8, bool, u8)> {
    let (&st, rest) = msg.split_first()?;
    let ch = (st & 0x0F) + 1;
    match (st & 0xF0, rest) {
        (0x90, [n, v, ..]) if *v > 0 => Some((ch, true, *n)),
        (0xB0, [c, v, ..]) if *v >= 64 => Some((ch, false, *c)),
        _ => None,
    }
}

/// A let-go: note off, note on at velocity 0, or a controller under 64.
/// Returns (channel 1-16, is_note, number).
pub fn release(msg: &[u8]) -> Option<(u8, bool, u8)> {
    let (&st, rest) = msg.split_first()?;
    let ch = (st & 0x0F) + 1;
    match (st & 0xF0, rest) {
        (0x80, [n, ..]) => Some((ch, true, *n)),
        (0x90, [n, 0, ..]) => Some((ch, true, *n)),
        (0xB0, [c, v, ..]) if *v < 64 => Some((ch, false, *c)),
        _ => None,
    }
}

/// A control at any position. Returns (channel 1-16, number, 0-127).
pub fn turn(msg: &[u8]) -> Option<(u8, u8, u8)> {
    match msg {
        [st, c, v, ..] if st & 0xF0 == 0xB0 => Some(((st & 0x0F) + 1, *c & 0x7F, *v & 0x7F)),
        _ => None,
    }
}

/// Where a knob at `pos` (0 to 127) puts a setting with this range.
pub fn knob_value(range: [f32; 2], pos: u8) -> f32 {
    let v = range[0] + (range[1] - range[0]) * (pos.min(127) as f32 / 127.0);
    (v * 100.0).round() / 100.0
}

/// The calls a knob makes with its setting at `v`: the target's setting, and
/// every number setting in its extra calls.
fn knob_calls(b: &Bind, v: f32) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    match &b.target {
        Some(Target::Param { chain, effect, param, .. }) => {
            out.push(("/app/fx/effect".to_string(), json!({ "chain": chain, "effect": effect, "params": { param: v } })));
        }
        Some(Target::Level { strip, what }) => {
            let (p, body) = level_call(strip, what, v);
            out.push((p.to_string(), body));
        }
        _ => {}
    }
    for c in &b.calls {
        let mut body = if c.body.is_null() { json!({}) } else { c.body.clone() };
        if let Some(ps) = body.get_mut("params").and_then(Value::as_object_mut) {
            for x in ps.values_mut().filter(|x| x.is_number()) {
                *x = json!(v);
            }
        }
        out.push((c.path.clone(), body));
    }
    out
}

/// The channel a button listens on, 0 for any.
fn chan(cfg: &MidiCfg, b: &Bind) -> u8 {
    b.channel.unwrap_or(cfg.channel)
}

pub fn find(cfg: &MidiCfg, ch: u8, note: bool, n: u8) -> Option<&Bind> {
    cfg.map.iter().find(|b| {
        let c = chan(cfg, b);
        (c == 0 || c == ch) && if note { b.note == Some(n) } else { b.cc == Some(n) }
    })
}

/// The last press seen, for learning a new button.
static LAST: Mutex<Option<(u8, bool, u8, SystemTime)>> = Mutex::new(None);

/// Remember this as the last thing played, for learning a new button. Any
/// controller position counts, so a knob parked below 64 can be learned,
/// and MIDI-track ports teach it too (miditrack calls this from `feed`).
pub fn learn(ch: u8, note: bool, n: u8) {
    *LAST.lock().unwrap() = Some((ch, note, n, SystemTime::now()));
}

/// Lights we just sent out, with when. The Stream Deck (through loopMIDI) can
/// bridge our own light bytes back to the input side; without this, each light
/// looks like a button press and toggles itself forever. A press that matches
/// one of these within a short window is treated as an echo and ignored.
static SENT_LIGHTS: Mutex<Vec<(u8, bool, u8, bool, Instant)>> = Mutex::new(Vec::new());
const ECHO_WINDOW: Duration = Duration::from_millis(300);

fn remember_light(ch: u8, note: bool, n: u8, on: bool) {
    let mut g = SENT_LIGHTS.lock().unwrap();
    let cutoff = Instant::now() - ECHO_WINDOW;
    g.retain(|x| x.4 > cutoff);
    g.push((ch, note, n, on, Instant::now()));
}

/// True when this incoming press is just our own light coming back. Only a
/// light-on byte can look like a press (velocity >= 64); light-off is velocity
/// 0, which `press()` already ignores.
fn is_echo(ch: u8, note: bool, n: u8) -> bool {
    let mut g = SENT_LIGHTS.lock().unwrap();
    let cutoff = Instant::now() - ECHO_WINDOW;
    g.retain(|x| x.4 > cutoff);
    g.iter().any(|l| l.3 && l.0 == ch && l.1 == note && l.2 == n)
}

pub fn last_press() -> Value {
    match *LAST.lock().unwrap() {
        Some((ch, note, n, t)) => {
            let ms = t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
            if note { json!({ "channel": ch, "note": n, "at": ms }) } else { json!({ "channel": ch, "cc": n, "at": ms }) }
        }
        None => Value::Null,
    }
}

/// Run what a press asks for. Returns what happened, for the log and the
/// test button.
pub fn on_press(app: &App, ch: u8, note: bool, n: u8) -> Result<String, String> {
    on_input(app, ch, note, n, None)
}

/// A press, or a knob turned to `pos`. A knob pressed like a button (the
/// test button) goes to the top of its range.
fn on_input(app: &App, ch: u8, note: bool, n: u8, pos: Option<u8>) -> Result<String, String> {
    *LAST.lock().unwrap() = Some((ch, note, n, SystemTime::now()));
    let cfg = load().ok_or("no button list yet")?;
    let b = find(&cfg, ch, note, n).ok_or_else(|| format!("nothing on channel {ch} {} {n}", if note { "note" } else { "control" }))?;
    let mut what = if b.label.is_empty() { format!("{} {n}", if note { "note" } else { "control" }) } else { b.label.clone() };
    let mut calls: Vec<(String, Value)> = Vec::new();
    if let Some(r) = b.range {
        let v = knob_value(r, pos.unwrap_or(127));
        what = format!("{what} at {v}");
        calls = knob_calls(b, v);
    } else {
        if let Some(t) = &b.target {
            let (p, body) = if b.hold && pos.is_none() { t.call_held(true).unwrap_or_else(|| t.call()) } else { t.call() };
            calls.push((p.into(), body));
        }
        calls.extend(b.calls.iter().map(|c| (c.path.clone(), if c.body.is_null() { json!({}) } else { c.body.clone() })));
    }
    let result = calls.iter().try_for_each(|(p, body)| serve::call(app, p, body.clone()).map(|_| ()));
    nudge();
    match result {
        Ok(()) => {
            applog::info("midi", format!("button: {what}"));
            Ok(what)
        }
        Err(e) => {
            applog::info("midi", format!("{what}: {e}"));
            Err(format!("{what}: {e}"))
        }
    }
}

/// A held button let go: switch its target back off. Buttons without
/// `hold` ignore the release.
pub fn on_release(app: &App, ch: u8, note: bool, n: u8) -> Result<Option<String>, String> {
    let cfg = load().ok_or("no button list yet")?;
    let Some(b) = find(&cfg, ch, note, n) else { return Ok(None) };
    if !b.hold || b.range.is_some() {
        return Ok(None);
    }
    let Some((p, body)) = b.target.as_ref().and_then(|t| t.call_held(false)) else { return Ok(None) };
    let what = if b.label.is_empty() { format!("{} {n}", if note { "note" } else { "control" }) } else { b.label.clone() };
    let r = serve::call(app, p, body).map(|_| ());
    nudge();
    match r {
        Ok(()) => {
            applog::info("midi", format!("let go: {what}"));
            Ok(Some(what))
        }
        Err(e) => Err(format!("{what}: {e}")),
    }
}

fn on_message(app: &App, port: &str, msg: &[u8]) {
    // MIDI tracks hear this port too, except for what a button already uses.
    if crate::miditrack::active() {
        let mapped = load().is_some_and(|c| crate::miditrack::is_mapped(&c, msg));
        crate::miditrack::feed(port, msg, mapped);
    }
    // A knob hears every position, not only presses, and has no light to echo.
    if let Some((ch, n, pos)) = turn(msg) {
        if load().is_some_and(|c| find(&c, ch, false, n).is_some_and(|b| b.range.is_some())) {
            let _ = on_input(app, ch, false, n, Some(pos));
            return;
        }
    }
    if let Some((ch, note, n)) = press(msg) {
        if is_echo(ch, note, n) {
            applog::info("midi", format!("echo dropped: {ch} {} {n}", if note { "note" } else { "control" }));
            return;
        }
        let _ = on_press(app, ch, note, n);
    } else if let Some((ch, note, n)) = release(msg) {
        let _ = on_release(app, ch, note, n);
    }
}

// ---------------------------------------------------------------- lights

fn effect_by_path<'a>(es: &'a [EffectCfg], p: &[usize]) -> Option<&'a EffectCfg> {
    let (&i, rest) = p.split_first()?;
    let e = es.get(i)?;
    if rest.is_empty() { Some(e) } else { effect_by_path(&e.effects, rest) }
}

fn effect<'a>(f: &'a crate::fx::FxFile, chain: &str, name: &str) -> Option<&'a EffectCfg> {
    let c = f.chain(chain)?;
    let p = serve::find_effect(&c.effects, name)?;
    effect_by_path(&c.effects, &p)
}

/// What the app looks like right now, enough to work out every light.
pub struct Now<'a> {
    pub session: &'a Session,
    pub fx: &'a crate::fx::FxFile,
    pub muted: bool,
    pub bypass: bool,
    pub recording: bool,
}

/// Whether a button's light is on. None means it has no light.
pub fn lit(t: &Target, now: &Now) -> Option<bool> {
    match t {
        Target::Strip { strip, what, value } => {
            let id = now.session.resolve(strip)?;
            let s = serve::strip_now(now.session, &id);
            let w = what.to_lowercase();
            let on = if w == "on" { !s["mute"].as_bool()? } else { s[w.as_str()].as_bool()? };
            Some(value.map(|v| on == v).unwrap_or(on))
        }
        Target::Effect { chain, effect: e, value } => {
            let on = effect(now.fx, chain, e)?.on;
            Some(value.map(|v| on == v).unwrap_or(on))
        }
        Target::Effects { chain, effects } => Some(effects.iter().any(|e| effect(now.fx, chain, e).is_some_and(|x| x.on))),
        Target::Param { chain, effect: e, param, value } => {
            let x = effect(now.fx, chain, e)?;
            if x.is_plugin() {
                // A plugin's own setting is only known once a key has moved it.
                return x.params.get(param).map(|v| *v >= 0.5);
            }
            if x.is_group() {
                let n: usize = param.strip_prefix("macro")?.parse().ok()?;
                let cur = x.macros.get(n.checked_sub(1)?)?.value;
                return match value {
                    Value::String(s) if s == "toggle" => Some(cur >= 0.5),
                    Value::Number(n) => Some((cur - n.as_f64()? as f32).abs() < 1e-3),
                    _ => None,
                };
            }
            let p = catalogue::find(&x.kind)?.params.iter().find(|p| p.id == param)?;
            let cur = x.params.get(param).copied().unwrap_or(p.def);
            Some(match value {
                Value::String(s) if s == "toggle" => cur >= 0.5,
                Value::String(s) if s.starts_with('+') => cur > p.def,
                Value::String(s) if s.starts_with('-') => cur < p.def,
                Value::Number(n) => (cur - n.as_f64()? as f32).abs() < 1e-3 && !(p.kind == "switch" && cur < 0.5),
                _ => return None,
            })
        }
        // A fader has no on and off to light.
        Target::Level { .. } => None,
        Target::Mute => Some(now.muted),
        Target::Bypass => Some(now.bypass),
        Target::Record => Some(now.recording),
    }
}

/// Every button's light, in list order.
pub fn lights(app: &App, cfg: &MidiCfg) -> Vec<Option<bool>> {
    let s = app.session();
    let bank = app.bank();
    let f = bank.snapshot();
    let now = Now {
        session: &s,
        fx: &f,
        muted: bank.muted.load(Ordering::Relaxed),
        bypass: bank.bypass.load(Ordering::Relaxed),
        recording: app.engine.recording(),
    };
    cfg.map.iter().map(|b| if b.range.is_some() { None } else { b.target.as_ref().and_then(|t| lit(t, &now)) }).collect()
}

/// The bytes that set one light: note on at full or zero velocity, or a
/// controller at 127 or 0.
pub fn light_msg(ch: u8, note: bool, n: u8, on: bool) -> [u8; 3] {
    let st = if note { 0x90 } else { 0xB0 } | (ch.clamp(1, 16) - 1);
    [st, n & 0x7F, if on { 127 } else { 0 }]
}

/// The port that carries lights: the one set, or the mirror of the input
/// ("Mackie2Daw" becomes "Daw2Mackie").
pub fn feedback_port(cfg: &MidiCfg) -> String {
    if !cfg.feedback.trim().is_empty() {
        return cfg.feedback.trim().to_string();
    }
    match cfg.port.trim().split_once('2') {
        Some((a, b)) if !a.is_empty() && !b.is_empty() => format!("{b}2{a}"),
        _ => String::new(),
    }
}

/// How many light messages went out since start, for the state view.
static LIGHTS_SENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

static NUDGE: OnceLock<Mutex<Sender<()>>> = OnceLock::new();

/// Ask the light sender to look again now.
pub fn nudge() {
    if let Some(tx) = NUDGE.get() {
        let _ = tx.lock().unwrap().send(());
    }
}

type Key = (u8, bool, u8);

fn light_thread(app: Arc<App>) {
    let (tx, rx) = channel::<()>();
    let _ = NUDGE.set(Mutex::new(tx));
    let mut out: Option<(String, MidiOutputConnection)> = None;
    let mut sent: HashMap<Key, bool> = HashMap::new();
    let mut last_look = Instant::now() - Duration::from_secs(60);
    let mut last_full = Instant::now();
    let mut held = false;
    loop {
        let _ = rx.recv_timeout(Duration::from_millis(500));
        // A press often changes several things at once; let them land.
        while rx.try_recv().is_ok() {}
        let Some(cfg) = load() else { continue };
        let want = feedback_port(&cfg);
        if last_look.elapsed() >= Duration::from_secs(5) || out.is_none() && want.is_empty() {
            last_look = Instant::now();
            if want.is_empty() {
                out = None;
                put(&FB_STATUS, "off: no light port");
            } else {
                let names = out_names();
                match (pick(&names, &want), &out) {
                    (Some(h), Some((open, _))) if *open == h => {}
                    (Some(h), _) => {
                        out = None;
                        match open_out(&h) {
                            Ok(c) => {
                                put(&FB_STATUS, format!("lights on {h}"));
                                out = Some((h, c));
                                sent.clear();
                                held = false;
                            }
                            Err(e) => put(&FB_STATUS, format!("can't open {h}: {e}")),
                        }
                    }
                    (None, _) => {
                        out = None;
                        put(&FB_STATUS, format!("waiting for a MIDI port called {want}"));
                    }
                }
            }
        }
        let Some((name, conn)) = out.as_mut() else { continue };
        if !app.engine.is_running() {
            // While the mixer is off another app (Ableton) owns the keys'
            // lights. Send nothing, and send them all once it comes on.
            if !held {
                put(&FB_STATUS, format!("holding lights on {name}: the mixer is off"));
                held = true;
            }
            sent.clear();
            continue;
        }
        if held {
            put(&FB_STATUS, format!("lights on {name}"));
            held = false;
        }
        if last_full.elapsed() >= Duration::from_secs(30) {
            // The Stream Deck app may have restarted and forgotten.
            sent.clear();
            last_full = Instant::now();
        }
        let ls = lights(&app, &cfg);
        for (b, l) in cfg.map.iter().zip(ls) {
            let (Some(on), ch) = (l, chan(&cfg, b)) else { continue };
            if ch == 0 {
                continue;
            }
            let key = match (b.note, b.cc) {
                (Some(n), _) => (ch, true, n),
                (None, Some(c)) => (ch, false, c),
                _ => continue,
            };
            if sent.get(&key) == Some(&on) {
                continue;
            }
            if conn.send(&light_msg(key.0, key.1, key.2, on)).is_ok() {
                LIGHTS_SENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                sent.insert(key, on);
                remember_light(key.0, key.1, key.2, on);
            }
        }
    }
}

// ---------------------------------------------------------------- ports

/// The best port for a wanted name: the same name first, then one that
/// holds it.
pub fn pick(names: &[String], want: &str) -> Option<String> {
    let w = want.trim().to_lowercase();
    if w.is_empty() {
        return None;
    }
    names
        .iter()
        .find(|n| n.trim().to_lowercase() == w)
        .or_else(|| names.iter().find(|n| name_matches(&w, n)))
        .cloned()
}

/// Whether a port name is the wanted one: the same name, or a name that
/// holds the wanted one ("keystep" in "Arturia KeyStep"). An empty wanted
/// name matches nothing; callers that mean every port say so themselves
/// (see miditrack's ALL_PORTS). This is the one port rule: `pick` prefers
/// an exact name over a holding one, and a track's port setting matches
/// through here too.
pub fn name_matches(want: &str, name: &str) -> bool {
    let w = want.trim().to_lowercase();
    if w.is_empty() {
        return false;
    }
    let n = name.trim().to_lowercase();
    n == w || n.contains(&w)
}

pub fn in_names() -> Vec<String> {
    let Ok(m) = MidiInput::new("Etcher") else { return Vec::new() };
    m.ports().iter().filter_map(|p| m.port_name(p).ok()).collect()
}

pub fn out_names() -> Vec<String> {
    let Ok(m) = MidiOutput::new("Etcher") else { return Vec::new() };
    m.ports().iter().filter_map(|p| m.port_name(p).ok()).collect()
}

fn open_in(name: &str, app: Arc<App>) -> Result<MidiInputConnection<()>, String> {
    let mut m = MidiInput::new("Etcher").map_err(|e| e.to_string())?;
    m.ignore(Ignore::All);
    let port = m.ports().into_iter().find(|p| m.port_name(p).ok().as_deref() == Some(name)).ok_or("port went away")?;
    let label = name.to_string();
    m.connect(&port, "etcher-in", move |_, msg, _| on_message(&app, &label, msg), ()).map_err(|e| e.to_string())
}

fn open_out(name: &str) -> Result<MidiOutputConnection, String> {
    let m = MidiOutput::new("Etcher").map_err(|e| e.to_string())?;
    let port = m.ports().into_iter().find(|p| m.port_name(p).ok().as_deref() == Some(name)).ok_or("port went away")?;
    m.connect(&port, "etcher-out").map_err(|e| e.to_string())
}

/// Start the listener and the light sender. Each opens its port when it
/// appears and again if it goes away (the Stream Deck app restarting).
pub fn start(app: Arc<App>) {
    let a = Arc::clone(&app);
    let _ = std::thread::Builder::new().name("midi-lights".into()).spawn(move || light_thread(a));
    let _ = std::thread::Builder::new().name("midi".into()).spawn(move || {
        let mut conn: Option<(String, MidiInputConnection<()>)> = None;
        loop {
            let was = conn.as_ref().map(|(n, _)| n.clone());
            let want = load().map(|c| c.port).unwrap_or_default();
            if want.trim().is_empty() {
                conn = None;
                put(&STATUS, "off: no port set in midi.json");
            } else {
                match (&conn, pick(&in_names(), &want)) {
                    (Some((open, _)), Some(h)) if *open == h => {}
                    (_, Some(h)) => {
                        conn = None;
                        match open_in(&h, Arc::clone(&app)) {
                            Ok(c) => {
                                put(&STATUS, format!("listening on {h}"));
                                conn = Some((h, c));
                                nudge();
                            }
                            Err(e) => put(&STATUS, format!("can't open {h}: {e}")),
                        }
                    }
                    (_, None) => {
                        conn = None;
                        put(&STATUS, format!("waiting for a MIDI port called {want}"));
                    }
                }
            }
            // The port a MIDI track was hearing notes on closed or changed:
            // its note-offs will never arrive, so queue an all-notes-off
            // for the tracks listening on it.
            if let Some(old) = was {
                if conn.as_ref().is_none_or(|(n, _)| n != &old) {
                    crate::miditrack::queue_all_notes_off(&old);
                }
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

/// Everything the Buttons page shows.
pub fn view(app: &App) -> Value {
    let cfg = load().unwrap_or_default();
    let ls = lights(app, &cfg);
    json!({
        "config": cfg,
        "file": path().to_string_lossy(),
        "status": status(),
        "feedback": feedback_status(),
        "feedback_port": feedback_port(&cfg),
        "lights_sent": LIGHTS_SENT.load(std::sync::atomic::Ordering::Relaxed),
        "inputs": in_names(),
        "outputs": out_names(),
        "last": last_press(),
        "lit": ls,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn release_reads_note_off_zero_velocity_and_low_cc() {
        assert_eq!(super::release(&[0x80, 60, 40]), Some((1, true, 60)));
        assert_eq!(super::release(&[0x91, 61, 0]), Some((2, true, 61)));
        assert_eq!(super::release(&[0xB0, 7, 0]), Some((1, false, 7)));
        assert_eq!(super::release(&[0x90, 60, 100]), None);
        assert_eq!(super::release(&[0xB0, 7, 100]), None);
    }

    #[test]
    fn held_param_goes_to_its_number_then_zero() {
        let t = super::Target::Param { chain: "C".into(), effect: "Beat Repeat".into(), param: "repeat".into(), value: serde_json::json!("toggle") };
        let (_, on) = t.call_held(true).unwrap();
        let (_, off) = t.call_held(false).unwrap();
        assert_eq!(on["params"]["repeat"], serde_json::json!(1));
        assert_eq!(off["params"]["repeat"], serde_json::json!(0));
        let e = super::Target::Effect { chain: "C".into(), effect: "Censor".into(), value: None };
        assert_eq!(e.call_held(true).unwrap().1["on"], serde_json::json!(true));
        assert!(super::Target::Mute.call_held(true).is_none());
    }

    use super::*;

    #[test]
    fn reads_presses() {
        assert_eq!(press(&[0x9F, 45, 127]), Some((16, true, 45)));
        assert_eq!(press(&[0x9F, 45, 0]), None);
        assert_eq!(press(&[0x8F, 45, 0]), None);
        assert_eq!(press(&[0xB0, 7, 100]), Some((1, false, 7)));
        assert_eq!(press(&[0xB0, 7, 10]), None);
    }

    #[test]
    fn knobs_move_a_setting_over_their_range() {
        assert_eq!(turn(&[0xBF, 3, 10]), Some((16, 3, 10)));
        assert_eq!(turn(&[0x9F, 3, 10]), None);
        assert_eq!(knob_value([-33.0, 33.0], 0), -33.0);
        assert_eq!(knob_value([-33.0, 33.0], 127), 33.0);
        assert!(knob_value([-33.0, 33.0], 64).abs() < 0.3, "the middle is about 0");
        let b: Bind = serde_json::from_value(json!({
            "cc": 3, "range": [-33, 33],
            "target": { "do": "param", "chain": "Voice", "effect": "Widener", "param": "offset", "value": 0 },
            "calls": [{ "path": "/app/fx/effect", "body": { "chain": "Board", "effect": "Widener", "params": { "offset": 0 } } }]
        }))
        .unwrap();
        let c = knob_calls(&b, 12.5);
        assert_eq!(c[0].1["params"]["offset"], json!(12.5));
        assert_eq!(c[1].1["chain"], json!("Board"));
        assert_eq!(c[1].1["params"]["offset"], json!(12.5), "the extra call moves too");
    }

    #[test]
    fn knobs_move_faders_pans_and_sends() {
        let b = |what: &str, lo: f32| -> Bind {
            serde_json::from_value(json!({ "cc": 7, "range": [lo, 1.0], "target": { "do": "level", "strip": "mic", "what": what } })).unwrap()
        };
        let vol = |v: f32| knob_calls(&b("volume", 0.0), v)[0].1["volume"].as_f64().unwrap();
        assert_eq!(knob_calls(&b("volume", 0.0), 1.0)[0].0, "/app/session/set");
        assert_eq!(vol(0.0), 0.0, "the bottom is silent");
        assert!((vol(1.0) - 3.981).abs() < 0.01, "the top is +12 dB");
        let unity = (60.0f32 / 72.0).powf(1.6);
        assert!((vol(unity) - 1.0).abs() < 0.001, "0 dB sits where the fader shows it");
        assert_eq!(knob_calls(&b("pan", -1.0), -1.0)[0].1["pan"], json!(-1.0));
        let s = &knob_calls(&b("send:hall", 0.0), unity)[0].1["sends"]["hall"];
        assert!((s["level"].as_f64().unwrap() - 1.0).abs() < 0.001);
        assert!(s.get("pre").is_none(), "a knob leaves the rest of the send alone");
        assert!(b("volume", 0.0).target.unwrap().call_held(true).is_none());
    }

    #[test]
    fn finds_on_channel() {
        let cfg: MidiCfg = serde_json::from_str(r#"{"port":"x","channel":16,"map":[{"note":45,"label":"Mic","calls":[{"path":"/app/fx/mute"}]},{"note":1,"channel":10,"label":"Rec"}]}"#).unwrap();
        assert_eq!(find(&cfg, 16, true, 45).map(|b| b.label.as_str()), Some("Mic"));
        assert!(find(&cfg, 1, true, 45).is_none());
        assert!(find(&cfg, 16, false, 45).is_none());
        assert_eq!(find(&cfg, 10, true, 1).map(|b| b.label.as_str()), Some("Rec"));
        assert!(find(&cfg, 16, true, 1).is_none());
    }

    #[test]
    fn targets_read_and_make_calls() {
        let b: Bind = serde_json::from_str(r#"{"note":90,"label":"Cut Off","target":{"do":"effect","chain":"Vocal FX Chain","effect":"Cut Off"}}"#).unwrap();
        let (p, body) = b.target.unwrap().call();
        assert_eq!(p, "/app/fx/effect");
        assert_eq!(body["on"], "toggle");
        let t: Target = serde_json::from_str(r#"{"do":"strip","strip":"Speakers","what":"on","value":true}"#).unwrap();
        assert_eq!(t.call().1["mute"], false);
        let t: Target = serde_json::from_str(r#"{"do":"param","chain":"V","effect":"Looper","param":"speed","value":"+12"}"#).unwrap();
        assert_eq!(t.call().1["params"]["speed"], "+12");
        let t: Target = serde_json::from_str(r#"{"do":"mute"}"#).unwrap();
        assert_eq!(t.call().0, "/app/fx/mute");
    }

    #[test]
    fn lights_follow_effects_and_settings() {
        let mut fx = crate::fx::seed();
        let mut looper = EffectCfg::new("looper", true, "Looper", &[("play", 1.0), ("speed", 12.0)]);
        looper.on = true;
        let cut = EffectCfg::new("distortion", false, "Cut Off", &[]);
        fx.chains[0].effects = vec![looper, cut];
        let chain = fx.chains[0].name.clone();
        let s = Session::default();
        let now = Now { session: &s, fx: &fx, muted: true, bypass: false, recording: false };
        let e = |name: &str| Target::Effect { chain: chain.clone(), effect: name.into(), value: None };
        let p = |param: &str, v: Value| Target::Param { chain: chain.clone(), effect: "Looper".into(), param: param.into(), value: v };
        assert_eq!(lit(&e("Looper"), &now), Some(true));
        assert_eq!(lit(&e("Cut Off"), &now), Some(false));
        assert_eq!(lit(&e("Nothing"), &now), None);
        assert_eq!(lit(&p("play", json!(1)), &now), Some(true));
        assert_eq!(lit(&p("play", json!(0)), &now), Some(false));
        assert_eq!(lit(&p("speed", json!("+12")), &now), Some(true));
        assert_eq!(lit(&p("speed", json!("-12")), &now), Some(false));
        assert_eq!(lit(&p("reverse", json!("toggle")), &now), Some(false));
        assert_eq!(lit(&Target::Mute, &now), Some(true));
        let both = Target::Effects { chain, effects: vec!["Looper".into(), "Cut Off".into()] };
        assert_eq!(lit(&both, &now), Some(true));
    }

    #[test]
    fn second_copy_of_a_name_is_reachable() {
        let mut fx = crate::fx::seed();
        let a = EffectCfg::new("distortion", false, "Maim", &[]);
        let mut b = EffectCfg::new("distortion", false, "Maim", &[]);
        b.on = true;
        let mut g = EffectCfg::new("group", true, "Rack", &[]);
        let mut c = EffectCfg::new("distortion", false, "Maim", &[]);
        c.on = false;
        g.effects = vec![c];
        fx.chains[0].effects = vec![a, b, g];
        let chain = fx.chains[0].name.clone();
        let s = Session::default();
        let now = Now { session: &s, fx: &fx, muted: false, bypass: false, recording: false };
        let e = |name: &str| Target::Effect { chain: chain.clone(), effect: name.into(), value: None };
        assert_eq!(serve::find_effect(&fx.chains[0].effects, "Maim #2"), Some(vec![1]));
        assert_eq!(serve::find_effect(&fx.chains[0].effects, "maim #3"), Some(vec![2, 0]));
        assert_eq!(serve::find_effect(&fx.chains[0].effects, "Maim #4"), None);
        assert_eq!(serve::find_effect(&fx.chains[0].effects, "Maim"), Some(vec![0]));
        assert_eq!(lit(&e("Maim #2"), &now), Some(true));
        assert_eq!(lit(&e("Maim #1"), &now), Some(false));
    }

    #[test]
    fn echo_of_own_lights_is_ignored() {
        // A press that matches one of our own light messages is an echo, not
        // a press. Record one, check it, then wait out the window.
        remember_light(16, true, 45, true);
        assert!(is_echo(16, true, 45));
        assert!(!is_echo(16, true, 46));
        assert!(!is_echo(10, true, 45));
        // Different kind (control vs note) should not match.
        assert!(!is_echo(16, false, 45));
        // A light-off cannot look like a press.
        remember_light(10, false, 7, false);
        assert!(!is_echo(10, false, 7));
    }

    #[test]
    fn light_bytes_and_ports() {
        assert_eq!(light_msg(16, true, 45, true), [0x9F, 45, 127]);
        assert_eq!(light_msg(10, true, 1, false), [0x99, 1, 0]);
        assert_eq!(light_msg(1, false, 3, true), [0xB0, 3, 127]);
        let cfg = MidiCfg { port: "Mackie2Daw".into(), ..Default::default() };
        assert_eq!(feedback_port(&cfg), "Daw2Mackie");
        let names = vec!["Daw2Mackie 1".to_string(), "Daw2Mackie".to_string()];
        assert_eq!(pick(&names, "daw2mackie").as_deref(), Some("Daw2Mackie"));
        assert_eq!(pick(&names[..1], "Daw2Mackie").as_deref(), Some("Daw2Mackie 1"));
        assert_eq!(pick(&names, ""), None);
    }
}
