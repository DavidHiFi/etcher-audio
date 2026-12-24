//! What the interface knows and how it changes it. Panels read the shared copies here and
//! call these methods; an edit shows at once and is then sent to the engine.

use crate::client::{Client, Method, Reply, To, OFFLINE, START_ENGINE};
use crate::kit;
use crate::layout::{self, Show};
use crate::model::*;
use crate::overlay::{Dialog, Menu, Toast};
use crate::theme::{self, *};
use eframe::egui::{self, Context, Id, Rect, Ui};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;

/// Something to do later with the whole app at hand: a menu choice, a dropped item.
pub type Do = Rc<dyn Fn(&mut App)>;
type After = Box<dyn FnOnce(&mut App, &Value)>;

/// The colours in an Ableton theme file. Theme files are a few kilobytes, so anything big isn't one.
fn ask(file: &str) -> Option<Pal> {
    if file.is_empty() || std::fs::metadata(file).ok()?.len() > 1 << 20 {
        return None;
    }
    theme::from_ask(&std::fs::read_to_string(file).ok()?)
}

/// Where a step sits: its chain and the way down to it.
pub type At = (String, Vec<usize>);

/// Choices about the window itself, kept between runs.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Saved {
    pub browser: bool,
    pub browser_w: f32,
    pub browser_tab: String,
    pub devices: bool,
    pub devices_h: f32,
    pub clip: bool,
    pub clip_h: f32,
    pub show: Show,
    pub returns: bool,
    pub returns_w: f32,
    pub mixer_h: f32,
    pub folds: BTreeSet<String>,
    pub card_w: BTreeMap<String, f32>,
    pub open: BTreeSet<String>,
    pub keys: BTreeMap<String, Vec<String>>,
    pub zoom: f32,
    pub view: String,
    pub grid: String,
    pub arr_zoom: f32,
    /// Beats between snapping lines; 0 is off.
    pub arr_snap: f64,
    pub arr_follow: bool,
    pub lane_h: f32,
    pub welcomed: bool,
    /// An Ableton theme file to take the colours from; empty for our own.
    pub ask: String,
    /// Give every new track and return its own Windows device.
    pub own_devices: bool,
    /// Start the sound engine when nothing answers.
    pub start_engine: bool,
    /// "screen", "60" or "30" pictures a second for the meters.
    pub meter_rate: String,
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            browser: true,
            browser_w: 260.0,
            browser_tab: "devices".into(),
            devices: true,
            devices_h: 252.0,
            clip: false,
            clip_h: 220.0,
            show: Show::default(),
            returns: true,
            returns_w: 0.0,
            mixer_h: 236.0,
            folds: BTreeSet::new(),
            card_w: BTreeMap::new(),
            open: ["fx", "fx/Voice"].map(String::from).into(),
            keys: BTreeMap::new(),
            zoom: 1.0,
            view: "session".into(),
            grid: "tracks".into(),
            arr_zoom: 14.0,
            arr_snap: 1.0,
            arr_follow: true,
            lane_h: 64.0,
            welcomed: false,
            ask: String::new(),
            own_devices: true,
            start_engine: true,
            meter_rate: "screen".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Level {
    pub now: [f32; 2],
    pub want: [f32; 2],
    pub hold: [f32; 2],
    pub hold_at: [f64; 2],
    /// Highest level since it was last cleared.
    pub top: f32,
    pub reduction: f32,
    pub slot: i64,
    pub pos: f32,
    pub perf: f32,
    /// Loudness over the last three seconds, in LUFS.
    pub loud: f32,
}

impl Default for Level {
    fn default() -> Self {
        Level { now: [-60.0; 2], want: [-60.0; 2], hold: [-60.0; 2], hold_at: [0.0; 2], top: -60.0, reduction: 0.0, slot: -1, pos: 0.0, perf: 0.0, loud: -70.0 }
    }
}

/// What the pointer is carrying between panes.
#[derive(Clone)]
pub enum Carry {
    Strip(String),
    Step(At),
    Device(Step),
    Sound(String),
    Clip(String, usize),
}

pub struct Rename {
    /// "strip:<id>", "scene:<n>", "clip:<track>:<n>", "step:<chain>:<path>".
    pub what: String,
    pub text: String,
    pub fresh: bool,
}

pub struct App {
    pub client: Client,
    pub ses: Rc<Session>,
    pub fx: Rc<Fx>,
    pub plugins: Rc<Plugins>,
    pub devices: Rc<Devices>,
    pub host: Rc<HostState>,
    pub host_ok: bool,
    /// Whether this window has already tried to start the device host.
    host_tried: bool,
    /// Device-host writes not yet answered, oldest first. The id is empty when the body has none.
    host_sent: VecDeque<(String, String)>,
    /// Strip ids whose device create has been sent and not yet seen in the host's list.
    making: BTreeSet<String>,
    /// Strips added while the driver was not ready. Pointed at their device once it can be made.
    pending_wire: BTreeSet<String>,
    /// The engine has answered since it was last started, so it may be started again.
    may_start: bool,
    started_at: f64,
    pub starting: bool,
    /// Why the engine could not be started.
    pub start_error: Option<String>,
    pub programs: Rc<Vec<Program>>,
    pub live: Rc<Live>,
    pub running: bool,
    pub recording: bool,
    pub error: Option<String>,
    pub offline: bool,
    pub loaded: bool,
    pub rev: u64,
    /// Pages of the engine used in one place each, by path.
    pub docs: HashMap<String, Rc<Value>>,
    pub levels: HashMap<String, Level>,
    /// What each Spectrum and Tuner shows, by chain and step.
    pub shots: HashMap<(String, String), Rc<etcher_fx::measure::Shot>>,
    /// Where each device that moves others stands: its value and its place in the cycle.
    pub moves: HashMap<(String, String), (f32, f32)>,
    pub saved: Saved,
    saved_was: Saved,
    saved_at: f64,
    /// When a hand last touched the window.
    touched: f64,
    pub path: Option<PathBuf>,
    pub sel: Vec<String>,
    pub step: Option<At>,
    pub slot: Option<(String, usize)>,
    pub scene: Option<usize>,
    /// The clip chosen in the arrangement.
    pub arr: Option<(String, String)>,
    /// The recording open in the editor.
    pub file: Option<String>,
    pub menu: Option<Menu>,
    /// A band picked from a menu, for the EQ with this key to show.
    pub band: Option<(String, usize)>,
    pub dialog: Option<Dialog>,
    pub toasts: Vec<Toast>,
    /// Where the space for notices ends: the top of the device panel, or the bottom of the window.
    pub floor: f32,
    pub rename: Option<Rename>,
    pub carry: Option<Carry>,
    pub drop: Option<Do>,
    pub query: String,
    /// Racks saved as files, read when the folder may have changed.
    pub racks: Vec<crate::racks::Rack>,
    /// The device being saved as a file, and its name in the engine.
    pub saving: Option<(At, String)>,
    /// The reverb a file window should open for, and the one it is open for.
    pub pick_for: Option<At>,
    pub picking: Option<crate::space::Picking>,
    pub midi_mode: bool,
    /// The control waiting for a key or knob, and the newest press before it started.
    pub learn: Option<(Value, String, i64)>,
    pub taps: Vec<f64>,
    pub t: f64,
    pub visible: bool,
    pub still: bool,
    want: BTreeSet<&'static str>,
    after: Vec<(String, After)>,
    polls: HashMap<&'static str, f64>,
    look: String,
    sig: String,
    fx_rev: u64,
    drawn_at: f64,
    /// Counts drawn frames, for the speed checks.
    pub frames: u64,
}

const SESSION: &str = "/app/session";
const FX: &str = "/app/fx";
const PLUGINS: &str = "/app/plugins";
const DEVICES: &str = "/app/devices";
pub const SETTINGS: &str = "/app/settings";
pub const SETS: &str = "/app/sets";
pub const MIDI: &str = "/app/midi";
pub const GRAPH: &str = "/app/graph";
pub const HISTORY: &str = "/app/undo/history";
pub const MIXER: &str = "/app/mixer";
pub const HEALTH: &str = "/app/health";
pub const LOG: &str = "/app/log?after=0";
pub const FILES: &str = "/app/editor/files";
pub const PREVIEW: &str = "/app/preview/state";
const ARR: &str = "/app/arr/live";
const CLIPS: &str = "/app/clips/live";

fn topics(path: &str) -> &'static [&'static str] {
    let p = path.split('?').next().unwrap_or("");
    let starts = |x: &str| p.starts_with(x);
    if starts("/app/sets") || p == "/app/undo" || p == "/app/redo" || starts("/app/engine") {
        &[SESSION, FX, PLUGINS, SETS, HISTORY]
    } else if starts("/app/session") || starts("/app/patch") || starts("/app/record") || starts("/app/routes") || starts("/app/vdev") || starts("/app/routing") {
        &[SESSION, SETS]
    } else if starts("/app/clips") {
        &[SESSION, CLIPS]
    } else if starts("/app/arr/transport") {
        &[ARR]
    } else if starts("/app/arr") {
        &[SESSION]
    } else if starts("/app/fx") {
        &[FX, PLUGINS]
    } else if starts("/app/plugins") {
        &[PLUGINS]
    } else if starts("/app/settings") {
        &[SETTINGS]
    } else if starts("/app/graph") {
        &[GRAPH]
    } else if starts("/app/midi/test") {
        &[]
    } else if starts("/app/midi") {
        &[MIDI]
    } else if starts("/app/mixer") || starts("/app/mic") {
        &[MIXER]
    } else if starts("/app/log") {
        &[LOG]
    } else if starts("/app/editor") {
        &[FILES]
    } else if starts("/app/preview") {
        &[PREVIEW]
    } else {
        &[]
    }
}

pub fn path_text(p: &[usize]) -> String {
    p.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(".")
}

fn apply_strip(s: &mut Strip, body: &Map<String, Value>) {
    let num = |v: &Value| v.as_f64().map(|x| x as f32);
    let text = |v: &Value| v.as_str().map(String::from);
    for (k, v) in body {
        match k.as_str() {
            "name" => s.name = text(v).unwrap_or_default(),
            "volume" => s.volume = num(v).unwrap_or(s.volume),
            "pan" => s.pan = num(v).unwrap_or(s.pan),
            "delay_ms" => s.delay_ms = num(v).unwrap_or(s.delay_ms),
            "mute" => s.mute = v.as_bool().unwrap_or(s.mute),
            "solo" => s.solo = v.as_bool().unwrap_or(s.solo),
            "arm" => s.arm = v.as_bool().unwrap_or(s.arm),
            "monitor" => s.monitor = v.as_bool().unwrap_or(s.monitor),
            "collapsed" => s.collapsed = v.as_bool().unwrap_or(s.collapsed),
            "to" => s.to = text(v).unwrap_or_default(),
            "input" => s.input = text(v).unwrap_or_default(),
            "color" => s.color = text(v).unwrap_or_default(),
            "icon" => s.icon = text(v).unwrap_or_default(),
            "effects" => s.effects = text(v).unwrap_or_default(),
            "midi_from" => s.midi_from = text(v).unwrap_or_default(),
            "midi_channel" => s.midi_channel = num(v).unwrap_or(0.0) as u8,
            "width" => s.width = num(v).unwrap_or(0.0) as u32,
            "from" => s.from = serde_json::from_value(v.clone()).ok(),
            "sends" => {
                for (r, x) in v.as_object().into_iter().flatten() {
                    match serde_json::from_value::<Send>(x.clone()) {
                        Ok(x) => {
                            s.sends.insert(r.clone(), x);
                        }
                        Err(_) => {
                            s.sends.remove(r);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// The name a strip wears in Windows sound settings.
fn windows_device_name(strip_name: &str) -> String {
    format!("Etcher {}", short_return(strip_name))
}

/// A strip that should have a Windows device. Main, groups and MIDI are never in this list.
#[derive(Clone)]
struct DevWant {
    id: String,
    name: String,
    ret: bool,
}

/// A device the host already has.
#[derive(Clone)]
struct DevHave {
    id: String,
    name: String,
    kind: String,
}

#[derive(Clone, Debug, PartialEq)]
enum DevAct {
    Make { id: String, name: String, kind: String },
    Rename { id: String, name: String, kind: String },
    Remove { id: String },
}

/// What to post so the Windows devices match the strips. Nothing while the driver is not ready,
/// and nothing for an id whose create has not come back yet.
fn reconcile_devices(own: bool, ready: bool, strips: &[DevWant], devices: &[DevHave], making: &BTreeSet<String>) -> Vec<DevAct> {
    if !ready {
        return Vec::new();
    }
    let mut out = Vec::new();
    for s in strips {
        if making.contains(&s.id) {
            continue;
        }
        let name = windows_device_name(&s.name);
        let kind = if s.ret { "recording" } else { "playback" };
        match devices.iter().find(|d| d.id == s.id) {
            None if own => out.push(DevAct::Make { id: s.id.clone(), name, kind: kind.into() }),
            Some(d) if d.name != name => out.push(DevAct::Rename {
                id: s.id.clone(),
                name,
                kind: if d.kind.is_empty() { kind.into() } else { d.kind.clone() },
            }),
            _ => {}
        }
    }
    let wanted: BTreeSet<&str> = strips.iter().map(|s| s.id.as_str()).collect();
    for d in devices {
        if !making.contains(&d.id) && !wanted.contains(d.id.as_str()) {
            out.push(DevAct::Remove { id: d.id.clone() });
        }
    }
    out
}

impl App {
    pub fn new(client: Client, path: Option<PathBuf>) -> App {
        let saved: Saved = path.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut a = App {
            client,
            ses: Rc::default(),
            fx: Rc::default(),
            plugins: Rc::default(),
            devices: Rc::default(),
            host: Rc::default(),
            host_ok: false,
            host_tried: false,
            host_sent: VecDeque::new(),
            making: BTreeSet::new(),
            pending_wire: BTreeSet::new(),
            may_start: true,
            started_at: f64::NEG_INFINITY,
            starting: false,
            start_error: None,
            programs: Rc::default(),
            live: Rc::default(),
            running: false,
            recording: false,
            error: None,
            offline: false,
            loaded: false,
            rev: 0,
            docs: HashMap::new(),
            levels: HashMap::new(),
            shots: HashMap::new(),
            moves: HashMap::new(),
            saved_was: saved.clone(),
            saved,
            saved_at: 0.0,
            touched: 0.0,
            path,
            sel: vec![],
            step: None,
            slot: None,
            scene: None,
            arr: None,
            file: None,
            menu: None,
            band: None,
            dialog: None,
            toasts: vec![],
            floor: f32::INFINITY,
            rename: None,
            carry: None,
            drop: None,
            query: String::new(),
            racks: vec![],
            saving: None,
            pick_for: None,
            picking: None,
            midi_mode: false,
            learn: None,
            taps: vec![],
            t: 0.0,
            visible: true,
            still: false,
            want: BTreeSet::new(),
            after: vec![],
            polls: HashMap::new(),
            look: String::new(),
            sig: String::new(),
            fx_rev: 0,
            drawn_at: 0.0,
            frames: 0,
        };
        for p in [SETTINGS, SESSION, FX, SETS, DEVICES, PLUGINS] {
            a.client.get(To::Engine, p);
        }
        a.ask_host();
        crate::racks::refresh(&mut a);
        a
    }

    /// The app on the stand-in engine, with everything answered at once.
    pub fn demo() -> (App, std::sync::Arc<crate::fake::Fake>) {
        App::demo_on(crate::fake::Fake::new())
    }

    pub fn demo_on(f: crate::fake::Fake) -> (App, std::sync::Arc<crate::fake::Fake>) {
        let f = std::sync::Arc::new(f);
        let mut a = App::new(Client::inline(f.clone()), None);
        a.saved.welcomed = true;
        a.saved_was = a.saved.clone();
        a.still = true;
        a.replies();
        (a, f)
    }

    pub fn prepare(&self, ctx: &Context) {
        ctx.options_mut(|o| {
            o.zoom_with_keyboard = false;
            o.fallback_theme = egui::Theme::Dark;
        });
        self.dress(ctx);
    }

    // ---- settings ----

    pub fn doc(&self, path: &str) -> Rc<Value> {
        self.docs.get(path).cloned().unwrap_or_default()
    }

    pub fn setting(&self, key: &str) -> Value {
        self.docs.get(SETTINGS).map(|d| d["settings"][key].clone()).unwrap_or_default()
    }
    pub fn set_on(&self, key: &str, def: bool) -> bool {
        self.setting(key).as_bool().unwrap_or(def)
    }
    pub fn set_num(&self, key: &str, def: f32) -> f32 {
        self.setting(key).as_f64().map(|v| v as f32).unwrap_or(def)
    }
    pub fn set_text(&self, key: &str) -> String {
        self.setting(key).as_str().unwrap_or("").to_string()
    }

    /// Changes one setting. The engine takes the whole list each time.
    pub fn change(&mut self, key: &str, v: Value) {
        let mut d = self.doc(SETTINGS);
        let m = Rc::make_mut(&mut d);
        if !m["settings"].is_object() {
            return self.toast("Settings have not loaded yet", true);
        }
        m["settings"][key] = v;
        let all = m["settings"].clone();
        self.docs.insert(SETTINGS.into(), d);
        self.client.post_latest(SETTINGS, "settings", all);
    }

    /// A file let go over the window: a rack, a sound or an Ableton colour theme.
    pub fn dropped_file(&mut self, p: &std::path::Path) {
        let ext = p.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        if crate::racks::is(p) {
            crate::racks::dropped(self, p);
        } else if ext == "ask" {
            self.wear(&p.to_string_lossy());
        } else if crate::space::SOUNDS.contains(&ext.as_str()) {
            let file = p.to_string_lossy();
            if !crate::space::dropped(self, &file) {
                crate::browser::place(self, &file);
            }
        } else {
            self.toast("Etcher opens racks, sounds and Ableton colour themes", true);
        }
    }

    /// Takes the colours of an Ableton theme file, or goes back to our own when it is empty.
    pub fn wear(&mut self, file: &str) {
        if !file.is_empty() && ask(file).is_none() {
            return self.toast("That file has no Ableton colours in it.", true);
        }
        self.saved.ask = file.into();
        self.save();
    }

    fn dress(&self, ctx: &Context) {
        let s = |k: &str| self.set_text(k);
        let light = match s("mode").as_str() {
            "light" => true,
            "system" | "auto" | "windows" => self.doc(SETTINGS)["system_light"].as_bool().unwrap_or(false),
            _ => false,
        };
        let name = if light { s("light_theme") } else { s("dark_theme") };
        let mut p = theme::by_name(if light && name.is_empty() { "latte" } else { &name });
        if let Some(own) = ask(&self.saved.ask) {
            p = own;
        }
        theme::set_pal(p);
        if let Some(c) = theme::parse_colour(&s("accent")) {
            p.accent = c;
        }
        if let Some(c) = theme::parse_colour(&s("accent2")) {
            p.accent2 = c;
        }
        p.radius = match s("radius").as_str() {
            "sharp" => 0,
            "soft" => 6,
            "custom" => self.set_num("radius_px", 12.0).clamp(0.0, 28.0) as u8,
            _ => 12,
        };
        let scale = self.set_num("scale", 100.0);
        p.text_scale = (if scale > 10.0 { scale / 100.0 } else { scale }).clamp(0.85, 1.3);
        theme::set_pal(p);
        theme::install_fonts(ctx, &s("font"), &s("font_name"));
        let mut v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        v.override_text_color = Some(p.text);
        v.panel_fill = p.crust;
        v.window_fill = p.mantle;
        v.extreme_bg_color = p.crust;
        v.selection.bg_fill = mix(p.base, p.accent, 0.45);
        v.selection.stroke = egui::Stroke::new(1.0, p.text);
        v.text_cursor.stroke = egui::Stroke::new(2.0, p.accent);
        for w in [&mut v.widgets.inactive, &mut v.widgets.noninteractive, &mut v.widgets.hovered, &mut v.widgets.active] {
            w.bg_fill = p.s1;
            w.weak_bg_fill = p.s1;
            w.bg_stroke = egui::Stroke::NONE;
        }
        v.widgets.hovered.bg_fill = p.s2;
        // The title bar follows this too.
        ctx.set_theme(if p.dark { egui::Theme::Dark } else { egui::Theme::Light });
        ctx.set_visuals(v);
        ctx.all_styles_mut(|s| {
            s.spacing.scroll = egui::style::ScrollStyle { bar_width: 8.0, floating_allocated_width: 0.0, ..egui::style::ScrollStyle::floating() };
            s.interaction.selectable_labels = false;
            s.spacing.item_spacing = egui::Vec2::ZERO;
        });
    }

    // ---- talking to the engine ----

    pub fn ask(&mut self, path: &str) {
        self.client.get(To::Engine, path);
    }
    pub fn ask_host(&mut self) {
        self.client.get(To::Devices, "/state");
        self.client.get(To::Devices, "/programs");
    }
    pub fn fetch(&mut self, path: &str) {
        self.client.get(To::Engine, path);
    }
    pub fn post(&mut self, path: &str, body: Value) {
        self.client.post(To::Engine, path, body);
    }
    pub fn post_then(&mut self, path: &str, body: Value, f: impl FnOnce(&mut App, &Value) + 'static) {
        self.after.push((path.to_string(), Box::new(f)));
        self.client.post(To::Engine, path, body);
    }
    pub fn host_post(&mut self, path: &str, body: Value) {
        let id = body.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        if path == "/device" && !id.is_empty() {
            self.making.insert(id.clone());
        }
        self.host_sent.push_back((path.to_string(), id));
        self.client.post(To::Devices, path, body);
    }

    pub fn start_engine(&mut self) {
        if !self.starting {
            (self.starting, self.may_start, self.started_at, self.start_error) = (true, false, self.t, None);
            self.post(START_ENGINE, json!({}));
        }
    }

    /// Takes in every answer that has arrived.
    pub fn replies(&mut self) {
        for _ in 0..200 {
            while let Some(r) = self.client.poll() {
                self.reply(r);
            }
            if self.client.writes == 0 && !self.want.is_empty() {
                for p in std::mem::take(&mut self.want) {
                    self.client.get(To::Engine, p);
                }
            } else if self.client.reads == 0 || self.client.writes > 0 {
                break;
            } else {
                // Answers may still be on their way from the worker thread.
                match self.client.poll() {
                    Some(r) => self.reply(r),
                    None => break,
                }
            }
        }
    }

    fn reply(&mut self, r: Reply) {
        if r.to == To::Devices {
            return self.host_reply(r);
        }
        if r.path == START_ENGINE {
            self.starting = false;
            self.start_error = r.result.err();
            return self.ask(SESSION);
        }
        let write = r.method != Method::Get;
        let f = if write { self.after.iter().position(|a| a.0 == r.path).map(|i| self.after.remove(i).1) } else { None };
        match r.result {
            Ok(v) => {
                self.may_start = true;
                if self.offline {
                    self.offline = false;
                    self.start_error = None;
                    self.want.extend([SETTINGS, SESSION, FX, SETS, DEVICES, PLUGINS]);
                }
                if write {
                    self.want.extend(topics(&r.path));
                    // A different set must not inherit a strip that was waiting to be wired.
                    if matches!(r.path.as_str(), "/app/sets/open" | "/app/sets/new" | "/app/sets/revert") {
                        self.pending_wire.clear();
                    }
                    if let Some(m) = v["message"].as_str().filter(|m| !m.is_empty()) {
                        self.toast(m, false);
                    }
                    if let Some(f) = f {
                        f(self, &v);
                    }
                } else {
                    self.take(&r.path, v);
                }
            }
            Err(e) if e == OFFLINE => {
                self.offline = true;
                // At most once a minute, so an engine that keeps stopping is not started for ever.
                if self.saved.start_engine && self.may_start && self.t - self.started_at > 60.0 {
                    self.start_engine();
                }
            }
            Err(e) => {
                if r.path == crate::racks::WHOLE {
                    self.saving = None;
                    self.toast(&e, true);
                } else if write {
                    self.want.extend(topics(&r.path));
                    self.toast(&e, true);
                } else {
                    self.docs.insert(r.path.clone(), Rc::new(json!({ "failed": e })));
                }
            }
        }
    }

    fn take(&mut self, path: &str, v: Value) {
        // A picture of the set taken before our newest change would undo it on screen.
        let stale = self.client.writes > 0;
        match path {
            SESSION if stale => {
                self.want.insert(SESSION);
            }
            crate::racks::WHOLE => crate::racks::saved(self, &v),
            FX if stale => {
                self.want.insert(FX);
            }
            SESSION => match serde_json::from_value::<SessionView>(v) {
                Ok(s) => {
                    self.running = s.running;
                    self.recording = s.recording;
                    self.error = s.error.filter(|e| !e.is_empty());
                    self.rev = s.rev;
                    self.live = Rc::new(s.live);
                    let changed = *self.ses != s.session;
                    if changed {
                        self.ses = Rc::new(s.session);
                    }
                    self.loaded = true;
                    self.prune();
                    // Undo, redo, opening a set and every other edit land here as a new session.
                    if changed {
                        self.sync_devices();
                    }
                }
                Err(e) => self.error = Some(format!("The set could not be read: {e}")),
            },
            FX => match serde_json::from_value::<Fx>(v) {
                Ok(x) => {
                    self.fx_rev = x.fx_rev;
                    self.fx = Rc::new(x);
                    self.prune();
                }
                Err(e) => self.toast(&format!("The devices could not be read: {e}"), true),
            },
            PLUGINS => match serde_json::from_value(v) {
                Ok(d) => self.plugins = Rc::new(d),
                Err(e) => self.toast(&format!("The plug-in list could not be read: {e}"), true),
            },
            DEVICES => match serde_json::from_value(v) {
                Ok(d) => self.devices = Rc::new(d),
                Err(e) => self.toast(&format!("The sound devices could not be read: {e}"), true),
            },
            _ => {
                self.docs.insert(path.to_string(), Rc::new(v));
            }
        }
    }

    fn host_reply(&mut self, r: Reply) {
        let sent = (r.method != Method::Get).then(|| self.host_sent.pop_front()).flatten();
        if r.result.is_err() {
            if let Some((path, id)) = sent.as_ref() {
                if path == "/device" {
                    self.making.remove(id);
                }
            }
        }
        match r.result {
            Ok(v) if v.is_array() => self.programs = Rc::new(serde_json::from_value(v).unwrap_or_default()),
            Ok(v) if v["driver"].is_string() => {
                self.host = Rc::new(serde_json::from_value(v).unwrap_or_default());
                self.host_ok = true;
                // A create stays protected until the list actually contains it.
                self.making.retain(|id| !self.host.devices.iter().any(|d| &d.id == id));
                // Our own create and remove already say what they did. Reconciling off that
                // answer would make a device again while the set still shows the old strips.
                let own_edit = sent.as_ref().is_some_and(|(p, _)| p == "/device" || p == "/device/remove");
                if !own_edit {
                    self.sync_devices();
                }
            }
            Ok(_) => {
                if r.method != Method::Get {
                    self.ask_host();
                }
            }
            Err(e) => {
                if r.path == "/start" {
                    // never set up on this PC, or turned off: Settings says so and offers it
                } else if r.method != Method::Get {
                    self.toast(&if e == OFFLINE { "Etcher's Windows devices are not running".to_string() } else { e }, true);
                } else if r.path == "/state" {
                    self.host_ok = false;
                    if self.saved.own_devices && !self.host_tried {
                        self.host_tried = true;
                        self.host_post("/start", json!({}));
                    }
                }
            }
        }
    }

    /// Lets go of anything chosen that no longer exists.
    fn prune(&mut self) {
        let ses = self.ses.clone();
        self.sel.retain(|id| ses.kind(id).is_some());
        if self.sel.is_empty() && self.loaded {
            if let Some(t) = ses.tracks.first() {
                self.sel.push(t.id.clone());
            }
        }
        if !self.fx.kinds.is_empty() && self.step.as_ref().is_some_and(|(c, p)| self.fx.chain(c).and_then(|c| c.at(p)).is_none()) {
            self.step = None;
        }
        if self.slot.as_ref().is_some_and(|s| ses.strip(&s.0).is_none()) {
            self.slot = None;
        }
    }

    // ---- each frame ----

    pub fn logic(&mut self, ctx: &Context) {
        self.t = ctx.input(|i| i.time);
        self.replies();
        if ctx.input(|i| !i.events.is_empty()) {
            self.touched = self.t;
        }
        // A blinking text cursor draws the whole window twice a second, so it rests when the hands do.
        let blink = self.t - self.touched < 10.0;
        if ctx.global_style().visuals.text_cursor.blink != blink {
            ctx.all_styles_mut(|s| s.visuals.text_cursor.blink = blink);
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|d| d.path().to_path_buf()).collect());
        for p in dropped {
            self.dropped_file(&p);
        }
        let look: String = ["mode", "dark_theme", "light_theme", "accent", "accent2", "radius", "radius_px", "scale", "font", "font_name"].iter().map(|k| self.setting(k).to_string() + "|").chain([self.saved.ask.clone(), self.doc(SETTINGS)["system_light"].to_string()]).collect();
        if look != self.look {
            self.look = look;
            self.dress(ctx);
        }
        kit::set_still(self.still || self.set_on("reduce_motion", false));
        self.client.set_meters(self.visible && !self.offline);
        if (ctx.zoom_factor() - self.saved.zoom).abs() > 0.001 {
            ctx.set_zoom_factor(self.saved.zoom.clamp(0.5, 2.0));
        }
        if self.saved != self.saved_was {
            if self.t - self.saved_at > 0.8 {
                self.save();
            } else {
                ctx.request_repaint_after_secs(0.9);
            }
        } else {
            self.saved_at = self.t;
        }
        if !self.visible {
            self.client.keep(vec![]);
            return;
        }
        self.meters(ctx);
        let arr = self.saved.view == "arrange";
        let every: [(&'static str, f64, bool); 9] = [
            (SESSION, if self.offline { 2.0 } else { 5.0 }, true),
            (SETS, 5.0, !self.offline),
            (PLUGINS, if self.plugins.busy() { 1.0 } else { 6.0 }, !self.offline),
            (CLIPS, 0.8, !self.offline && self.levels.values().any(|l| l.slot >= 0)),
            (ARR, 0.25, !self.offline && arr),
            (MIXER, 1.5, matches!(self.dialog, Some(Dialog::Apps { .. }))),
            (HEALTH, 3.0, matches!(self.dialog, Some(Dialog::Health))),
            (LOG, 2.0, matches!(self.dialog, Some(Dialog::Log { .. }))),
            ("host", if self.host.setup.is_some() { 1.0 } else if self.host_ok { 6.0 } else { 20.0 }, true),
        ];
        // The client's own threads ask, and the window sleeps until one of them has news.
        let host = |p: &'static str| if p == "host" { vec![(To::Devices, "/state"), (To::Devices, "/programs")] } else { vec![(To::Engine, p)] };
        if !self.client.keep(every.iter().filter(|e| e.2).flat_map(|&(p, s, _)| host(p).into_iter().map(move |(to, p)| (to, p, s))).collect()) {
            self.ask_by_hand(ctx, every);
        }
        if self.learn.is_some() {
            self.learning(ctx);
        }
        self.toasts.retain(|x| x.until > self.t || x.until == 0.0);
        if let Some(n) = self.toasts.iter().map(|x| x.until).filter(|u| *u > 0.0).min_by(f64::total_cmp) {
            ctx.request_repaint_after_secs((n - self.t).max(0.01) as f32);
        }
    }

    /// Asks for each page when its time comes, for a client without threads: the demo and the tests.
    fn ask_by_hand(&mut self, ctx: &Context, every: [(&'static str, f64, bool); 9]) {
        // Questions nearly due go along with one that is, so a quiet window wakes once instead of five times.
        let due = every.iter().any(|(p, s, on)| *on && self.polls.get(p).is_none_or(|last| self.t - last >= *s));
        let mut next = f64::MAX;
        for (p, s, on) in every {
            if !on {
                self.polls.remove(p);
                continue;
            }
            let last = *self.polls.entry(p).or_insert(if matches!(p, MIXER | HEALTH | LOG | ARR) { -99.0 } else { self.t });
            if self.t - last >= if due { s * 0.6 } else { s } {
                self.polls.insert(p, self.t);
                if p == "host" { self.ask_host() } else { self.ask(p) }
                next = next.min(s);
            } else {
                next = next.min(s - (self.t - last));
            }
        }
        if next < f64::MAX && !self.still {
            ctx.request_repaint_after_secs(next.max(0.05) as f32);
        }
    }

    pub fn feed(&mut self, m: MeterFrame) {
        for s in m.strips {
            let l = self.levels.entry(s.id).or_default();
            l.want = [db(s.peak[0]).min(12.0), db(s.peak[1]).min(12.0)];
            l.top = l.top.max(db(s.peak[0].max(s.peak[1])));
            (l.reduction, l.slot, l.pos, l.perf, l.loud) = (s.reduction, s.slot, s.pos, s.perf, s.loud);
        }
        self.shots = m.screens.into_iter().map(|s| ((s.chain, s.step), Rc::new(s.shot))).collect();
        self.moves = m.moves.into_iter().map(|s| ((s.chain, s.step), (s.value, s.phase))).collect();
        if m.sig != self.sig {
            if !self.sig.is_empty() {
                self.want.insert(SESSION);
            }
            self.sig = m.sig;
        }
        if m.fx_rev != self.fx_rev {
            self.fx_rev = m.fx_rev;
            self.want.insert(FX);
        }
        self.running = m.running;
    }

    fn meters(&mut self, ctx: &Context) {
        if let Some(m) = self.client.take_meters() {
            self.feed(m);
        }
        let fall = match self.set_text("meter_fall").as_str() {
            "slow" => 14.0,
            "fast" => 60.0,
            _ => 28.0,
        };
        let stay = match self.set_text("meter_hold").as_str() {
            "off" | "none" => 0.0,
            "long" => 3.0,
            "always" => f64::MAX,
            _ => 1.2,
        };
        let dt = (self.t - self.drawn_at).clamp(0.0, 0.1) as f32;
        self.drawn_at = self.t;
        let mut moving = false;
        for l in self.levels.values_mut() {
            for i in 0..2 {
                let to = l.want[i];
                l.now[i] = if to >= l.now[i] { to } else { (l.now[i] - fall * dt).max(to) };
                if l.now[i] >= l.hold[i] {
                    (l.hold[i], l.hold_at[i]) = (l.now[i], self.t);
                } else if self.t - l.hold_at[i] > stay {
                    l.hold[i] = (l.hold[i] - 40.0 * dt).max(l.now[i]);
                }
                moving |= l.now[i] > to + 0.05 || (l.hold[i] > l.now[i] + 0.05 && stay < f64::MAX);
            }
        }
        if moving && !self.still {
            match self.saved.meter_rate.as_str() {
                "30" => ctx.request_repaint_after_secs(1.0 / 30.0),
                "60" => ctx.request_repaint_after_secs(1.0 / 60.0),
                _ => ctx.request_repaint(),
            }
        }
    }

    pub fn save(&mut self) {
        self.saved_was = self.saved.clone();
        self.saved_at = self.t;
        let Some(p) = &self.path else { return };
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        // Written beside and swapped in, so a crash never leaves half a file.
        let tmp = p.with_extension("new");
        if std::fs::write(&tmp, serde_json::to_vec_pretty(&self.saved).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, p);
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        self.frames += 1;
        let win = ui.max_rect();
        ui.painter().rect_filled(win, 0, pal().crust);
        crate::keys::handle(self, ui.ctx());
        self.drop = None;
        let rows = layout::rows_min(&self.saved.show, self.ses.returns.len());
        let session = self.saved.view == "session";
        let f = layout::frame(
            win,
            layout::Want {
                side: self.saved.browser.then_some(self.saved.browser_w),
                devices: self.saved.devices.then_some(self.saved.devices_h),
                clip: (self.saved.clip && self.saved.view != "clips").then_some(self.saved.clip_h),
                view_min: if session { rows.min(win.height() * 0.62) } else { 220.0 },
            },
        );
        crate::bar::show(self, ui, f.bar);
        if let Some(r) = f.side {
            crate::browser::show(self, ui, r);
            let g = kit::splitter(ui, Rect::from_min_max(r.right_top(), egui::pos2(r.right() + layout::GAP, r.bottom())), nid("split", "browser"), false, "Browser width");
            kit::help(&g, || "Drag to resize the browser. Double-click for the usual width.".into());
            if g.double_clicked() {
                self.saved.browser_w = Saved::default().browser_w;
            } else if g.dragged() {
                self.saved.browser_w = (r.width() + g.drag_delta().x).clamp(layout::SIDE_MIN, layout::SIDE_MAX);
            }
        }
        if self.offline && !self.loaded {
            self.waiting(ui, f.view);
        } else {
            match self.saved.view.as_str() {
                "arrange" => crate::arrange::show(self, ui, f.view),
                "clips" => crate::clips::show(self, ui, f.view),
                "patch" => crate::patch::show(self, ui, f.view),
                _ => crate::session::show(self, ui, f.view),
            }
        }
        if let Some(r) = f.clip {
            self.pane_edge(ui, r, true);
            crate::clips::pane(self, ui, r);
        }
        self.floor = f.devices.map_or(f32::INFINITY, |r| r.top());
        if let Some(r) = f.devices {
            self.pane_edge(ui, r, false);
            crate::devices::show(self, ui, r);
        }
        crate::status::show(self, ui, f.status);
        crate::overlay::show(self, ui, win);
        crate::space::poll(self, ui);
        if self.carry.is_some() && ui.input(|i| !i.pointer.primary_down()) {
            self.carry = None;
            if let Some(d) = self.drop.take() {
                d(self);
            }
        }
    }

    fn pane_edge(&mut self, ui: &mut Ui, r: Rect, clip: bool) {
        let (name, id) = if clip { ("Clip panel height", "clip") } else { ("Device panel height", "devices") };
        let g = kit::splitter(ui, Rect::from_min_max(egui::pos2(r.left(), r.top() - layout::GAP), r.right_top()), nid("split", id), true, name);
        kit::help(&g, || "Drag to resize this panel. Its bottom edge stays put. Double-click for the usual height.".into());
        let mut dy = if g.dragged() { g.drag_delta().y } else { 0.0 };
        if g.has_focus() {
            ui.memory_mut(|m| m.set_focus_lock_filter(g.id, egui::EventFilter { vertical_arrows: true, ..Default::default() }));
            ui.input(|i| {
                for (k, v) in [(egui::Key::ArrowUp, -16.0), (egui::Key::ArrowDown, 16.0), (egui::Key::PageUp, -64.0), (egui::Key::PageDown, 64.0)] {
                    dy += v * i.num_presses(k) as f32;
                }
            });
        }
        let home = g.double_clicked() || (g.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Home)));
        let d = Saved::default();
        let h = if home { if clip { d.clip_h } else { d.devices_h } } else if dy != 0.0 { layout::drag_top(r.height(), dy) } else { return };
        *(if clip { &mut self.saved.clip_h } else { &mut self.saved.devices_h }) = h;
        ui.ctx().request_repaint();
    }

    fn waiting(&mut self, ui: &mut Ui, r: Rect) {
        let c = pal();
        kit::card(ui.painter(), r);
        let m = r.center();
        let row = |y: f32, h: f32| Rect::from_center_size(egui::pos2(m.x, m.y + y), egui::vec2(r.width() - 48.0, h));
        kit::text(ui.painter(), row(-34.0, 24.0), egui::Align2::CENTER_CENTER, if self.starting { "Starting the sound engine" } else { "The sound engine is not answering" }, fb(17.0), c.text);
        let more = match &self.start_error {
            _ if self.starting => "Your set opens as soon as it is ready.",
            Some(e) => e.as_str(),
            None => "This window keeps trying and fills in as soon as it is back.",
        };
        kit::text(ui.painter(), row(-8.0, 20.0), egui::Align2::CENTER_CENTER, more, f(13.0), c.dim);
        let b = Rect::from_center_size(egui::pos2(m.x, m.y + 28.0), egui::vec2(120.0, 30.0));
        if !self.starting && kit::btn("Start it").show(ui, b, nid("waiting", "start")).clicked() {
            self.start_engine();
        }
    }

    // ---- small helpers ----

    pub fn toast(&mut self, s: &str, bad: bool) {
        let secs = match self.setting("toast_len") {
            Value::Number(n) => n.as_f64().unwrap_or(4.0),
            Value::String(s) if s == "short" => 2.5,
            Value::String(s) if s == "long" => 8.0,
            _ => 4.0,
        };
        self.toasts.retain(|t| t.text != s);
        self.toasts.push(Toast { text: s.into(), bad, until: self.t + if bad { secs.max(6.0) } else { secs }, action: None });
        if self.toasts.len() > 2 {
            self.toasts.remove(0);
        }
    }
    pub fn toast_with(&mut self, s: &str, label: &str, f: impl Fn(&mut App) + 'static) {
        self.toast(s, false);
        if let Some(t) = self.toasts.last_mut() {
            t.action = Some((label.into(), Rc::new(f)));
            t.until = self.t + 7.0;
        }
    }

    pub fn main_sel(&self) -> Option<&str> {
        self.sel.last().map(String::as_str)
    }
    pub fn is_sel(&self, id: &str) -> bool {
        self.sel.iter().any(|s| s == id)
    }
    /// Chooses a strip. `add` toggles it in the choice, `span` takes everything between.
    pub fn pick(&mut self, id: &str, add: bool, span: bool) {
        self.scene = None;
        if span {
            let order = self.ses.order();
            let a = self.sel.first().and_then(|s| order.iter().position(|o| o == s)).unwrap_or(0);
            if let Some(b) = order.iter().position(|o| o == id) {
                let first = order[a].clone();
                self.sel = order[a.min(b)..=a.max(b)].to_vec();
                self.sel.retain(|s| *s != first);
                self.sel.insert(0, first);
            }
        } else if add {
            if self.is_sel(id) && self.sel.len() > 1 {
                self.sel.retain(|s| s != id);
            } else if !self.is_sel(id) {
                self.sel.push(id.into());
            }
        } else {
            if self.sel.len() != 1 || self.sel[0] != id {
                self.step = None;
            }
            self.sel = vec![id.into()];
        }
    }

    pub fn start_rename(&mut self, what: String, text: &str) {
        self.rename = Some(Rename { what, text: text.into(), fresh: true });
    }

    /// Draws the rename box when `what` is being renamed. The new name once it is accepted.
    pub fn rename_box(&mut self, ui: &mut Ui, r: Rect, what: &str) -> Option<Option<String>> {
        let mut n = self.rename.take_if(|n| n.what == what)?;
        let id = nid("rename", what);
        let resp = kit::field(ui, r, id, &mut n.text, "");
        if n.fresh {
            n.fresh = false;
            resp.request_focus();
            kit::select_all(ui, id, &n.text);
            self.rename = Some(n);
            ui.ctx().request_repaint();
            return Some(None);
        }
        let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
        if esc {
            return Some(None);
        }
        if enter || resp.lost_focus() {
            let t = n.text.trim().to_string();
            return Some((!t.is_empty()).then_some(t));
        }
        self.rename = Some(n);
        Some(None)
    }

    // ---- strips ----

    pub fn set_strip(&mut self, id: &str, mut body: Value) {
        if let (Some(s), Some(b)) = (Rc::make_mut(&mut self.ses).strip_mut(id), body.as_object()) {
            apply_strip(s, b);
        }
        body["strip"] = json!(id);
        self.client.post_latest("/app/session/set", id, body);
    }

    /// The strips an edit on `id` reaches: every chosen one when it is among them.
    pub fn reach(&self, id: &str) -> Vec<String> {
        if self.sel.len() > 1 && self.is_sel(id) { self.sel.clone() } else { vec![id.into()] }
    }

    pub fn set_volume(&mut self, id: &str, to: f32) {
        let ses = self.ses.clone();
        let Some(s) = ses.strip(id) else { return };
        let step = to - db(s.volume);
        for x in self.reach(id) {
            let Some(o) = ses.strip(&x) else { continue };
            if x == id {
                self.set_strip(&x, json!({ "volume": gain(to) }));
            } else if ses.kind(&x) != Some(Kind::Group) && o.volume > 0.001 && step.is_finite() {
                self.set_strip(&x, json!({ "volume": gain((db(o.volume) + step).clamp(-59.0, FADER_TOP)) }));
            }
        }
    }

    pub fn set_pan(&mut self, id: &str, to: f32) {
        let ses = self.ses.clone();
        let step = to - ses.strip(id).map_or(0.0, |s| s.pan);
        for x in self.reach(id) {
            if let Some(o) = ses.strip(&x) {
                self.set_strip(&x, json!({ "pan": if x == id { to } else { (o.pan + step).clamp(-1.0, 1.0) } }));
            }
        }
    }

    /// `level` in dB; nothing takes the send out.
    pub fn set_send(&mut self, id: &str, to: &str, level: Option<f32>) {
        let ses = self.ses.clone();
        let had = ses.strip(id).and_then(|s| s.sends.get(to)).map(|s| s.level);
        for x in self.reach(id) {
            let Some(o) = ses.strip(&x) else { continue };
            let cur = o.sends.get(to).copied().unwrap_or_default();
            let next = match level {
                None => Value::Null,
                Some(d) if x == id => json!({ "level": gain(d), "pre": cur.pre, "off": false }),
                Some(d) => {
                    if cur.level <= 0.001 || ses.kind(&x).is_none_or(|k| matches!(k, Kind::Return | Kind::Main | Kind::Group)) {
                        continue;
                    }
                    let step = d - db(had.unwrap_or(0.0));
                    json!({ "level": gain((db(cur.level) + step).clamp(-59.0, 0.0)), "pre": cur.pre, "off": cur.off })
                }
            };
            self.set_strip(&x, json!({ "sends": { to: next } }));
        }
    }
    pub fn send_flag(&mut self, id: &str, to: &str, pre: Option<bool>, off: Option<bool>) {
        let cur = self.ses.strip(id).and_then(|s| s.sends.get(to)).copied().unwrap_or_default();
        self.set_strip(id, json!({ "sends": { to: { "level": cur.level, "pre": pre.unwrap_or(cur.pre), "off": off.unwrap_or(cur.off) } } }));
    }

    /// Flips mute, solo, arm or monitor. Solo turns the others off unless `keep`.
    pub fn flip(&mut self, id: &str, what: &str, keep: bool) {
        let Some(s) = self.ses.strip(id) else { return };
        let on = !match what {
            "mute" => s.mute,
            "solo" => s.solo,
            "arm" => s.arm,
            _ => s.monitor,
        };
        let who = self.reach(id);
        let alone = what == "solo" && on && who.len() == 1 && !keep && self.set_on("solo_exclusive", true);
        if alone {
            let m = Rc::make_mut(&mut self.ses);
            for t in m.tracks.iter_mut().chain(&mut m.returns).chain(&mut m.groups) {
                t.solo = false;
            }
        }
        for x in who {
            let k = self.ses.kind(&x);
            if (what == "arm" && !matches!(k, Some(Kind::Audio | Kind::Midi | Kind::Return))) || (what == "solo" && k == Some(Kind::Main)) {
                continue;
            }
            let mut b = json!({ what: on });
            if alone {
                b["solo_alone"] = json!(true);
            }
            self.set_strip(&x, b);
        }
    }

    pub fn rename_strip(&mut self, id: &str, name: &str) {
        if self.ses.strip(id).is_none_or(|s| s.name == name) {
            return;
        }
        self.set_strip(id, json!({ "name": name }));
        if let Some(d) = self.own_device(id).cloned() {
            self.host_post("/device", json!({ "id": d.id, "name": windows_device_name(name), "kind": d.kind }));
        }
    }

    pub fn own_device(&self, strip: &str) -> Option<&OwnDevice> {
        self.host.devices.iter().find(|d| d.id == strip)
    }
    /// The Windows id behind a program's device, which the device host gives as our own id when it is one of ours.
    pub fn windows_id<'a>(&'a self, device: &'a str) -> &'a str {
        self.host.devices.iter().find(|d| d.id == device).map_or(device, |d| d.endpoint_id.as_str())
    }
    /// The device a program was given, in words. None when Windows decides.
    pub fn program_device(&self, device: &Option<String>) -> Option<String> {
        let id = device.as_deref()?;
        let own = self.host.devices.iter().find(|d| d.id == id || d.endpoint_id == id).map(|d| d.name.clone());
        let any = || self.devices.devices.iter().find(|d| d.id == id).map(|d| d.name.clone());
        Some(own.or_else(any).unwrap_or_else(|| "A device that is gone".into()))
    }
    /// Makes the Windows device and points the strip at it. Only for a strip just added, or one
    /// the person asked for: opening a set must not move routes that are already chosen.
    pub fn make_device(&mut self, id: &str) {
        let Some(s) = self.ses.strip(id) else { return };
        let ret = self.ses.kind(id) == Some(Kind::Return);
        let (name, kind) = (windows_device_name(&s.name), if ret { "recording" } else { "playback" });
        self.host_post("/device", json!({ "id": id, "name": name, "kind": kind }));
        if ret {
            self.set_strip(id, json!({ "to": format!("device:etcher:{id}:to") }));
        } else {
            self.set_strip(id, json!({ "from": { "device": format!("etcher:{id}:from") }, "input": "" }));
        }
    }

    /// A strip still on the route it was given at birth, so pointing it at its own device
    /// replaces nothing the person chose.
    fn route_untouched(&self, id: &str) -> bool {
        let Some(s) = self.ses.strip(id) else { return false };
        if self.ses.kind(id) == Some(Kind::Return) {
            s.to == "master" || s.to.is_empty()
        } else {
            s.from.is_none() && s.input.is_empty()
        }
    }

    /// Makes, renames and removes Windows devices so they match the open set.
    fn sync_devices(&mut self) {
        if !self.loaded {
            return;
        }
        let strips: Vec<DevWant> = self
            .ses
            .tracks
            .iter()
            .filter(|t| t.kind != "midi")
            .map(|t| DevWant { id: t.id.clone(), name: t.name.clone(), ret: false })
            .chain(self.ses.returns.iter().map(|t| DevWant { id: t.id.clone(), name: t.name.clone(), ret: true }))
            .collect();
        let have: Vec<DevHave> = self.host.devices.iter().map(|d| DevHave { id: d.id.clone(), name: d.name.clone(), kind: d.kind.clone() }).collect();
        let making = self.making.clone();
        let ready = self.host_ok && self.host.driver == "ready";
        self.pending_wire.retain(|id| strips.iter().any(|s| s.id == *id));
        for act in reconcile_devices(self.saved.own_devices, ready, &strips, &have, &making) {
            match act {
                // The device only, unless this strip was added while the driver was not ready:
                // that one has no route of its own yet. An existing set is moved by `moveover`.
                DevAct::Make { id, name, kind } => {
                    if self.pending_wire.remove(&id) && self.route_untouched(&id) {
                        self.make_device(&id);
                    } else {
                        self.host_post("/device", json!({ "id": id, "name": name, "kind": kind }));
                    }
                }
                DevAct::Rename { id, name, kind } => self.host_post("/device", json!({ "id": id, "name": name, "kind": kind })),
                DevAct::Remove { id } => self.host_post("/device/remove", json!({ "id": id })),
            }
        }
    }

    pub fn add_strip(&mut self, kind: &'static str) {
        self.saved.view = "session".into();
        self.post_then("/app/session/add", json!({ "kind": kind }), move |a, v| {
            if let Ok(s) = serde_json::from_value::<Session>(v["session"].clone()) {
                a.ses = Rc::new(s);
            }
            let Some(id) = v["id"].as_str().map(String::from) else { return };
            a.pick(&id, false, false);
            if kind != "midi" && a.saved.own_devices {
                if a.host_ok && a.host.driver == "ready" {
                    a.make_device(&id);
                } else {
                    a.pending_wire.insert(id.clone());
                }
            }
            let name = a.ses.name_of(&id).to_string();
            a.start_rename(format!("strip:{id}"), &name);
        });
    }

    pub fn delete_strips(&mut self, ids: Vec<String>) {
        let ids: Vec<String> = ids.into_iter().filter(|i| i != MAIN).collect();
        if ids.is_empty() {
            return self.toast("Main cannot be deleted", false);
        }
        let ret = ids.iter().any(|i| self.ses.kind(i) == Some(Kind::Return));
        let what = if ids.len() == 1 { self.ses.name_of(&ids[0]).to_string() } else { format!("{} tracks", ids.len()) };
        let body = if ret { "Every send into it goes too. Ctrl+Z brings it back." } else { "Its clips and settings go with it. Ctrl+Z brings it back." };
        self.dialog = Some(Dialog::confirm(&format!("Delete {what}?"), body, "Delete", move |a| {
            for id in &ids {
                if a.own_device(id).is_some() {
                    a.host_post("/device/remove", json!({ "id": id }));
                }
                a.post("/app/session/remove", json!({ "strip": id }));
            }
        }));
    }

    pub fn move_strip(&mut self, id: &str, by: i32) {
        let s = self.ses.clone();
        let list = if s.kind(id) == Some(Kind::Return) { &s.returns } else { &s.tracks };
        if s.kind(id) == Some(Kind::Group) {
            let Some(first) = list.iter().position(|t| t.group.as_deref() == Some(id)) else { return };
            let rest = list.iter().filter(|t| t.group.as_deref() != Some(id)).count() as i32;
            let to = if by > 0 { (first as i32 + 1).min(rest) } else { first as i32 - 1 };
            if to >= 0 && to != first as i32 {
                self.post("/app/session/move", json!({ "strip": id, "index": to }));
            }
        } else if let Some(i) = list.iter().position(|t| t.id == id) {
            let to = i as i32 + by;
            if to >= 0 && (to as usize) < list.len() {
                self.post("/app/session/move", json!({ "strip": id, "index": to }));
            }
        }
    }

    // ---- devices ----

    /// The strip whose devices show, and its chain's name.
    pub fn chain_of(&self, strip: &str) -> Option<String> {
        self.ses.strip(strip).map(|s| s.effects.clone()).filter(|e| !e.is_empty())
    }

    pub fn edit_chain(&mut self, chain: &str, f: impl FnOnce(&mut Chain) -> bool) -> bool {
        let x = Rc::make_mut(&mut self.fx);
        let Some(c) = x.chains.iter_mut().find(|c| c.name == chain) else { return false };
        if !f(c) {
            return false;
        }
        let all = json!({ "chains": x.chains });
        self.post("/app/fx/chains", all);
        true
    }

    /// Adds a device to a strip, making the strip's chain first when it has none.
    pub fn add_step(&mut self, strip: &str, step: Step, place: Option<(Vec<usize>, usize)>) {
        let name = step.title(&self.fx.kinds.clone()).to_string();
        let chain = match self.chain_of(strip) {
            Some(c) if self.fx.chain(&c).is_some() => c,
            _ => {
                let base = self.ses.name_of(strip).to_string();
                let free = (1..).map(|i| if i == 1 { base.clone() } else { format!("{base} {i}") }).find(|n| self.fx.chain(n).is_none()).unwrap();
                Rc::make_mut(&mut self.fx).chains.push(Chain { name: free.clone(), ..Default::default() });
                free
            }
        };
        let mut at = vec![];
        self.edit_chain(&chain, |c| {
            let (list, i) = place.unwrap_or((vec![], c.effects.len()));
            let Some(l) = c.list_mut(&list) else { return false };
            let i = i.min(l.len());
            l.insert(i, step);
            at = list;
            at.push(i);
            true
        });
        if self.chain_of(strip).as_deref() != Some(&chain) {
            self.set_strip(strip, json!({ "effects": chain }));
        }
        self.saved.devices = true;
        self.pick(strip, false, false);
        self.step = Some((chain, at));
        self.toast(&format!("{name} added to {}", self.ses.clone().name_of(strip)), false);
    }

    pub fn step_on(&mut self, at: &At, on: bool) {
        if let Some(s) = Rc::make_mut(&mut self.fx).chains.iter_mut().find(|c| c.name == at.0).and_then(|c| c.at_mut(&at.1)) {
            s.on = on;
        }
        self.post("/app/fx/effect", json!({ "chain": at.0, "path": at.1, "on": on }));
    }

    pub fn set_param(&mut self, at: &At, param: &str, v: f32) {
        if let Some(s) = Rc::make_mut(&mut self.fx).chains.iter_mut().find(|c| c.name == at.0).and_then(|c| c.at_mut(&at.1)) {
            if let Some(i) = param.strip_prefix("macro").and_then(|i| i.parse::<usize>().ok()) {
                while s.macros.len() < i {
                    s.macros.push(Macro::default());
                }
                s.macros[i - 1].value = v;
            } else {
                s.params.insert(param.into(), v);
            }
        }
        let key = format!("{}|{}", at.0, path_text(&at.1));
        self.client.post_latest("/app/fx/effect", &key, json!({ "chain": at.0, "path": at.1, "params": { param: v } }));
    }

    pub fn open_window(&mut self, at: &At) {
        let id = self.fx.chain(&at.0).and_then(|c| c.at(&at.1)).map(|s| s.id.clone()).unwrap_or_default();
        self.post("/app/plugins/open", json!({ "chain": at.0, "path": at.1, "id": id }));
    }

    pub fn fold_key(at: &At) -> String {
        format!("{}|{}", at.0, path_text(&at.1))
    }

    /// Moves a step, taking its fold, width and choice along.
    pub fn move_step(&mut self, from: At, chain: String, list: Vec<usize>, index: usize) {
        if from.0 != chain {
            let Some(step) = self.fx.chain(&from.0).and_then(|c| c.at(&from.1)).cloned() else { return };
            let (last, up) = (from.1[from.1.len() - 1], from.1[..from.1.len() - 1].to_vec());
            let x = Rc::make_mut(&mut self.fx);
            if let Some(l) = x.chains.iter_mut().find(|c| c.name == from.0).and_then(|c| c.list_mut(&up)) {
                l.remove(last);
            }
            self.edit_chain(&chain, |c| {
                let Some(l) = c.list_mut(&list) else { return false };
                let i = index.min(l.len());
                l.insert(i, step);
                true
            });
            self.step = None;
            return;
        }
        // Tag each step with where it was, move, then read the tags back.
        fn tag(l: &mut [Step], at: &mut Vec<usize>) {
            for (i, s) in l.iter_mut().enumerate() {
                at.push(i);
                s.extra.insert("_was".into(), json!(path_text(at)));
                tag(&mut s.effects, at);
                at.pop();
            }
        }
        fn untag(l: &mut [Step], at: &mut Vec<usize>, out: &mut HashMap<String, Vec<usize>>) {
            for (i, s) in l.iter_mut().enumerate() {
                at.push(i);
                if let Some(Value::String(w)) = s.extra.remove("_was") {
                    out.insert(w, at.clone());
                }
                untag(&mut s.effects, at, out);
                at.pop();
            }
        }
        let mut moved = HashMap::new();
        let ok = self.edit_chain(&chain, |c| {
            tag(&mut c.effects, &mut vec![]);
            let ok = c.move_step(&from.1, &list, index);
            untag(&mut c.effects, &mut vec![], &mut moved);
            ok
        });
        if !ok {
            return;
        }
        let head = format!("{chain}|");
        let to = |k: &String| match k.strip_prefix(&head).and_then(|p| moved.get(p)) {
            Some(p) => format!("{head}{}", path_text(p)),
            None => k.clone(),
        };
        self.saved.folds = self.saved.folds.iter().map(to).collect();
        self.saved.card_w = self.saved.card_w.iter().map(|(k, v)| (to(k), *v)).collect();
        self.step = moved.get(&path_text(&from.1)).map(|p| (chain, p.clone()));
    }

    // ---- clips ----

    pub fn set_clip(&mut self, track: &str, slot: usize, mut body: Value) {
        if let Some(Some(c)) = Rc::make_mut(&mut self.ses).strip_mut(track).and_then(|t| t.clips.get_mut(slot)) {
            let mut v = json!(c);
            crate::client::merge(&mut v, body.clone());
            if let Ok(n) = serde_json::from_value(v) {
                *c = n;
            }
        }
        body["track"] = json!(track);
        body["slot"] = json!(slot);
        self.client.post_latest("/app/clips/set", &format!("{track}:{slot}"), body);
    }

    pub fn set_lane(&mut self, track: &str, clips: Vec<ArrClip>) {
        if let Some(t) = Rc::make_mut(&mut self.ses).strip_mut(track) {
            t.arr = clips.clone();
        }
        self.client.post_latest("/app/arr/set", "lanes", json!({ "lanes": { track: clips } }));
    }

    pub fn beat(&self) -> (f64, bool) {
        let d = self.doc(ARR);
        (d["arr"]["beat"].as_f64().unwrap_or(0.0), d["arr"]["playing"].as_bool().unwrap_or(false))
    }
    pub fn playing(&self, track: &str, slot: usize) -> bool {
        self.levels.get(track).is_some_and(|l| l.slot == slot as i64)
            || self.doc(CLIPS)["play"].as_str().is_some_and(|p| p.split(',').any(|x| x.rsplit_once(':').is_some_and(|(t, s)| t == track && s.parse() == Ok(slot))))
    }

    // ---- MIDI ----

    /// Waits for the next key or knob and gives it to `target`.
    pub fn start_learn(&mut self, target: Value, label: String) {
        let at = self.doc("/app/midi/learn")["last"]["at"].as_i64().unwrap_or(-1);
        self.learn = Some((target, label, at));
        self.polls.insert("learn", -9.0);
        self.ask("/app/midi/learn");
    }

    fn learning(&mut self, ctx: &Context) {
        let last = self.doc("/app/midi/learn")["last"].clone();
        let now = last["at"].as_i64().unwrap_or(-1);
        let Some((target, label, was)) = self.learn.clone() else { return };
        if was < 0 {
            if now >= 0 {
                self.learn = Some((target, label, now));
            }
        } else if now > was {
            self.learn = None;
            let mut m = json!({ "label": label, "channel": last["channel"], "target": target });
            for k in ["note", "cc"] {
                if !last[k].is_null() {
                    m[k] = last[k].clone();
                }
            }
            // A turning knob covers the setting's whole range; a pad only flips it.
            if !m["cc"].is_null() {
                if let Some(r) = crate::devices::range_of(self, &m["target"]) {
                    m["range"] = json!(r);
                }
            }
            self.midi_edit(|map| {
                map.retain(|x| x["channel"] != m["channel"] || x["note"] != m["note"] || x["cc"] != m["cc"]);
                map.push(m);
            });
            return self.toast(&format!("{label} now follows that key"), false);
        }
        if self.t - self.polls.get("learn").copied().unwrap_or(-9.0) > 0.3 {
            self.polls.insert("learn", self.t);
            self.ask("/app/midi/learn");
        }
        ctx.request_repaint_after_secs(0.3);
    }

    pub fn midi_edit(&mut self, f: impl FnOnce(&mut Vec<Value>)) {
        let mut d = self.doc(MIDI);
        let m = Rc::make_mut(&mut d);
        if !m["config"].is_object() {
            return self.toast("The key list has not loaded yet", true);
        }
        if !m["config"]["map"].is_array() {
            m["config"]["map"] = json!([]);
        }
        f(m["config"]["map"].as_array_mut().unwrap());
        let all = m["config"].clone();
        self.docs.insert(MIDI.into(), d);
        self.post(MIDI, all);
    }

    /// Asks for a page the first time a panel needs it.
    pub fn need(&mut self, path: &'static str) {
        if !self.docs.contains_key(path) {
            self.docs.insert(path.into(), Rc::default());
            self.ask(path);
        }
    }
    pub fn need_owned(&mut self, path: &str) {
        if !self.docs.contains_key(path) {
            self.docs.insert(path.into(), Rc::default());
            self.ask(path);
        }
    }
}

pub fn nid(owner: &str, part: &str) -> Id {
    kit::nid(owner, part)
}

/// Writes how often the window draws, and why, to the file named in `ETCHER_FRAMES`.
struct Frames {
    file: std::fs::File,
    since: std::time::Instant,
    drawn: u32,
    cpu: f32,
    why: BTreeMap<String, u32>,
}

impl Frames {
    fn open() -> Option<Frames> {
        let file = std::fs::File::create(std::env::var_os("ETCHER_FRAMES")?).ok()?;
        Some(Frames { file, since: std::time::Instant::now(), drawn: 0, cpu: 0.0, why: BTreeMap::new() })
    }
    fn note(&mut self, ctx: &Context, frame: &eframe::Frame) {
        use std::io::Write;
        self.drawn += 1;
        self.cpu += frame.info().cpu_usage.unwrap_or(0.0);
        for c in ctx.repaint_causes() {
            *self.why.entry(format!("{c:?}")).or_default() += 1;
        }
        let s = self.since.elapsed().as_secs_f32();
        if s >= 2.0 {
            let _ = writeln!(self.file, "{:.1} frames a second, {:.1} ms each, because {:?}", self.drawn as f32 / s, self.cpu * 1000.0 / self.drawn as f32, self.why);
            (self.since, self.drawn, self.cpu) = (std::time::Instant::now(), 0, 0.0);
            self.why.clear();
        }
    }
}

/// Etcher's own icon for the title bar and taskbar.
pub fn icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default()
}

/// The app as a real window.
pub struct Win(pub App, Option<Frames>);

impl Win {
    pub fn new(app: App) -> Win {
        Win(app, Frames::open())
    }
}

impl eframe::App for Win {
    fn logic(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        let seen = ctx.input(|i| {
            let v = i.viewport();
            !v.minimized.unwrap_or(false) && !v.occluded.unwrap_or(false) && v.visible().unwrap_or(true)
        });
        self.0.visible = seen;
        self.0.logic(ctx);
    }
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        if let Some(f) = &mut self.1 {
            f.note(ui.ctx(), frame);
        }
        self.0.ui(ui);
    }
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        pal().crust.to_normalized_gamma_f32()
    }
    fn on_exit(&mut self) {
        self.0.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    /// Frames drawn in a minute nobody touches the window.
    fn drawn_at_rest(ready: impl Fn(&mut App)) -> u32 {
        let (mut a, _) = App::demo();
        a.still = false;
        ready(&mut a);
        let mut s = crate::gpu::Stage::new(a, 1440.0, 900.0);
        for _ in 0..100 {
            s.skip(0.05);
        }
        let (end, mut n) = (s.t + 60.0, 0);
        while s.t < end {
            s.skip(s.next.clamp(1.0 / 60.0, 60.0));
            n += 1;
        }
        // egui insists that somebody takes the letters and pictures it made.
        s.step(0.0).textures_delta.clear();
        n
    }

    #[test]
    fn the_window_wears_its_own_icon() {
        let i = icon();
        assert_eq!((i.width, i.height), (256, 256));
    }

    #[test]
    fn a_window_left_alone_hardly_draws() {
        use crate::overlay::Dialog;
        let cases: [(&str, fn(&mut App)); 6] = [
            ("mixer", |_| {}),
            ("patch bay", |a| a.saved.view = "patch".into()),
            ("clips", |a| a.saved.view = "clips".into()),
            ("welcome", |a| a.dialog = Some(Dialog::Welcome)),
            ("settings", |a| a.dialog = Some(Dialog::settings("sound"))),
            ("health", |a| a.dialog = Some(Dialog::Health)),
        ];
        let n: Vec<(&str, u32)> = cases.iter().map(|(name, f)| (*name, drawn_at_rest(f))).collect();
        assert!(n.iter().all(|x| x.1 <= 150), "frames in a minute: {n:?}");
    }

    #[test]
    fn every_way_to_add_a_track_is_one_the_engine_knows() {
        let (mut a, _) = App::demo();
        let was = (a.ses.tracks.len(), a.ses.returns.len());
        for id in ["new_audio", "new_midi", "new_return"] {
            (crate::keys::CMDS.iter().find(|c| c.id == id).unwrap().run)(&mut a);
            a.replies();
        }
        assert_eq!((a.ses.tracks.len(), a.ses.returns.len()), (was.0 + 2, was.1 + 1));
        assert!(a.toasts.iter().all(|t| !t.bad));
    }

    #[test]
    fn a_silent_engine_is_started_and_the_set_opens() {
        let (a, f) = App::demo_on(Fake::asleep(None));
        assert!(a.loaded && !a.offline && !a.starting && !a.ses.tracks.is_empty());
        assert_eq!(f.writes().iter().filter(|p| *p == START_ENGINE).count(), 1);
    }

    #[test]
    fn an_engine_that_cannot_start_is_tried_once_and_says_why() {
        let (mut a, f) = App::demo_on(Fake::asleep(Some("No sound card")));
        for _ in 0..5 {
            a.ask(SESSION);
            a.replies();
        }
        assert!(a.offline && !a.starting);
        assert_eq!(a.start_error.as_deref(), Some("No sound card"));
        assert_eq!(f.writes().iter().filter(|p| *p == START_ENGINE).count(), 1);
    }

    fn want(id: &str, name: &str, ret: bool) -> DevWant {
        DevWant { id: id.into(), name: name.into(), ret }
    }
    fn have(id: &str, name: &str, kind: &str) -> DevHave {
        DevHave { id: id.into(), name: name.into(), kind: kind.into() }
    }
    fn making(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn devices_follow_the_strips() {
        let mic = want("mic", "Studio Mic", false);
        let ret = want("b", "B-HD 650", true);
        let acts = reconcile_devices(true, true, &[mic.clone(), ret], &[have("mic", "Etcher Studio Mic", "playback"), have("gone", "Etcher Gone", "playback"), have("new", "Etcher New", "playback")], &making(&["new"]));
        assert_eq!(acts, vec![DevAct::Make { id: "b".into(), name: "Etcher HD 650".into(), kind: "recording".into() }, DevAct::Remove { id: "gone".into() }]);

        let acts = reconcile_devices(true, true, &[mic.clone()], &[have("mic", "Etcher Mic", "playback")], &making(&[]));
        assert_eq!(acts, vec![DevAct::Rename { id: "mic".into(), name: "Etcher Studio Mic".into(), kind: "playback".into() }]);

        let acts = reconcile_devices(false, true, &[want("b", "B-HD 650", true)], &[have("mic", "Etcher Studio Mic", "playback")], &making(&[]));
        assert_eq!(acts, vec![DevAct::Remove { id: "mic".into() }]);

        assert!(reconcile_devices(true, true, &[mic.clone()], &[], &making(&["mic"])).is_empty());
        assert!(reconcile_devices(true, false, &[mic.clone()], &[have("gone", "Etcher Gone", "playback")], &making(&[])).is_empty());
        assert!(reconcile_devices(true, true, &[mic.clone()], &[have("mic", "Etcher Studio Mic", "playback")], &making(&[])).is_empty());
        let acts = reconcile_devices(true, true, &[mic], &[have("mic", "Etcher Studio Mic", "playback"), have("midi", "Etcher Keys", "playback")], &making(&[]));
        assert_eq!(acts, vec![DevAct::Remove { id: "midi".into() }]);
    }

    #[test]
    fn opening_a_set_adds_its_devices_without_moving_its_routes() {
        let (mut a, f) = App::demo();
        let mic = a.ses.strip("mic").unwrap();
        assert_eq!(mic.from, Some(Source::Device { device: "asio".into() }));
        assert_eq!(mic.input, "1");
        assert_eq!(a.ses.strip("loud").unwrap().from, None);
        assert_eq!(a.ses.strip("b-phones").unwrap().to, "master");
        let wrote = f.writes();
        assert!(wrote.iter().any(|p| p == "/device"), "{wrote:?}");
        assert!(wrote.iter().all(|p| p == "/device" || p == "/device/remove"), "{wrote:?}");

        // The driver coming ready after the set is open is the same promise.
        let before = wrote.len();
        a.making.clear();
        std::rc::Rc::make_mut(&mut a.host).devices.clear();
        a.sync_devices();
        assert_eq!(a.ses.strip("mic").unwrap().input, "1");
        assert_eq!(a.ses.strip("loud").unwrap().from, None);
        assert_eq!(a.ses.strip("b-phones").unwrap().to, "master");
        let extra: Vec<_> = f.writes().into_iter().skip(before).collect();
        assert!(extra.iter().any(|p| p == "/device") && extra.iter().all(|p| p == "/device"), "{extra:?}");
    }

    #[test]
    fn a_track_added_before_the_driver_is_ready_is_wired_once_it_is() {
        let (mut a, _) = App::demo();
        a.host_ok = false;
        a.add_strip("track");
        a.replies();
        assert_eq!(a.ses.strip("track-1").unwrap().from, None);
        assert_eq!(a.ses.strip("mic").unwrap().input, "1");
        a.host_ok = true;
        a.sync_devices();
        assert_eq!(a.ses.strip("track-1").unwrap().from, Some(Source::Device { device: "etcher:track-1:from".into() }));
        assert_eq!(a.ses.strip("mic").unwrap().input, "1");
        assert_eq!(a.ses.strip("b-phones").unwrap().to, "master");
    }

    #[test]
    fn a_new_track_is_pointed_at_the_device_it_just_got() {
        let (mut a, _) = App::demo();
        a.add_strip("track");
        a.replies();
        let t = a.ses.strip("track-1").unwrap();
        assert_eq!(t.from, Some(Source::Device { device: "etcher:track-1:from".into() }));
        assert_eq!(t.input, "");
        a.add_strip("return");
        a.replies();
        assert_eq!(a.ses.strip("return-1").unwrap().to, "device:etcher:return-1:to");
    }
}
