//! The session view: every strip on one row grid, so tracks, returns and the main line up.

use crate::app::{nid, App, Carry, Rename};
use crate::keys::{self, entry, tip};
use crate::kit;
use crate::layout::{self, Row, Rows, GAP};
use crate::model::{db, db_text, letter, pan_text, short_return, Kind, Source, Strip};
use crate::overlay::{head, item, line, more, on_right, Dialog, Item, Menu};
use crate::theme::{parse_colour, edge, f, fb, ic, ink_on, mix, pal, strip_icon, STRIP_COLOURS, STRIP_ICONS};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Rect, Sense, StrokeKind, Ui};
use serde_json::{json, Value};
use std::rc::Rc;

const PAD: f32 = 8.0;
/// Empty rows kept under the last scene, so there is always somewhere to drop a sound.
const SPARE: usize = 2;

pub fn strip_colour(s: &Strip) -> Color32 {
    parse_colour(&s.color).unwrap_or(pal().dim)
}

fn row(s: Rect, r: Row) -> Rect {
    Rect::from_min_max(pos2(s.left() + PAD, s.top() + r.0), pos2(s.right() - PAD, s.top() + r.1))
}

/// In MIDI mode, covers a control so the next click ties it to a key or knob.
pub fn learnable(app: &mut App, ui: &mut Ui, r: Rect, target: Value, label: &str) {
    if !app.midi_mode {
        return;
    }
    let c = pal();
    let resp = ui.interact(r, nid("learn", &format!("{target}")), Sense::click());
    let on = app.learn.as_ref().is_some_and(|l| l.0 == target);
    let tied = app.doc(crate::app::MIDI)["config"]["map"].as_array().is_some_and(|m| m.iter().any(|x| x["target"] == target));
    let col = if on { c.peach } else if resp.hovered() { c.lavender } else if tied { c.green } else { c.mauve };
    ui.painter().rect_stroke(r, kit::cr(kit::r_ctl(r.height()).min(6.0)), edge(col), StrokeKind::Inside);
    kit::help(&resp, || if on { "Now press a key or turn a knob.".into() } else if tied { format!("{label} already follows a key. Click to choose another.") } else { format!("Click, then press the key or turn the knob for {label}.") });
    if resp.clicked() {
        app.start_learn(target, label.into());
    }
}

fn target(id: &str, param: &str) -> Value {
    let on_off = matches!(param, "mute" | "solo" | "arm");
    json!({"do": if on_off { "strip" } else { "level" }, "strip": id, "what": param})
}

pub fn colour_menu(now: &str, pick: impl Fn(&mut App, &'static str) + 'static) -> Vec<Item> {
    let pick = Rc::new(pick);
    STRIP_COLOURS.iter().map(|&(key, name)| {
        let pick = pick.clone();
        item(name, move |a| pick(a, key)).dot(parse_colour(key).unwrap_or(pal().dim)).tick(key == now)
    }).collect()
}

/// Everything a strip can do, for its right-click menu.
pub fn strip_menu(app: &App, id: &str) -> Vec<Item> {
    let s = app.ses.clone();
    let (Some(kind), Some(t)) = (s.kind(id), s.strip(id)) else { return vec![] };
    let own = |id: &str| id.to_string();
    let main = kind == Kind::Main;
    let mut v = vec![];
    let i = own(id);
    if !main {
        let n = t.name.clone();
        v.push(item("Rename", move |a| a.start_rename(format!("strip:{i}"), &n)).icon(ic::EDIT).hint(keys::shown(app, "rename")));
    }
    let i = own(id);
    v.push(more("Colour", colour_menu(&t.color, move |a, k| a.set_strip(&i, json!({"color": k})))).dot(strip_colour(t)));
    let icons = STRIP_ICONS.iter().map(|&(key, name)| {
        let i = own(id);
        item(name, move |a| a.set_strip(&i, json!({"icon": key}))).icon(strip_icon(key)).tick(key == t.icon)
    }).collect();
    v.push(more("Icon", icons).icon(strip_icon(&t.icon)));
    if !main {
        v.push(line());
        if kind != Kind::Group {
            let i = own(id);
            v.push(item("Duplicate", move |a| a.post("/app/session/duplicate", json!({"strip": i}))).hint(keys::shown(app, "duplicate")));
        }
        if matches!(kind, Kind::Audio | Kind::Midi) {
            let ids = if app.is_sel(id) { app.sel.clone() } else { vec![own(id)] };
            v.push(item("Group", move |a| a.post("/app/session/group", json!({"strips": ids}))).icon(ic::FOLDER).hint(keys::shown(app, "group")));
            if t.group.is_some() {
                let i = own(id);
                v.push(item("Take out of its group", move |a| a.post("/app/session/ungroup", json!({"strip": i}))));
            }
        }
        if kind == Kind::Group {
            let i = own(id);
            v.push(item("Ungroup", move |a| a.post("/app/session/ungroup", json!({"group": i}))).icon(ic::FOLDER));
        }
        let (l, r) = (own(id), own(id));
        v.push(item("Move left", move |a| a.move_strip(&l, -1)).icon(ic::LEFT).hint(keys::shown(app, "move_left")));
        v.push(item("Move right", move |a| a.move_strip(&r, 1)).icon(ic::RIGHT).hint(keys::shown(app, "move_right")));
        if kind != Kind::Group {
            v.push(line());
            v.push(head("Windows sound device"));
            match app.own_device(id) {
                Some(d) => v.push(item(&d.name, |_| ()).icon(ic::CHECK).when(false)),
                None => {
                    let i = own(id);
                    v.push(item("Give it its own device", move |a| a.make_device(&i)).icon(ic::SPEAKER).when(app.host_ok));
                }
            }
            v.push(more("Send a program here", program_items(app, id)).icon(ic::APP));
        }
    }
    v.push(line());
    let i = own(id);
    v.push(item("Usual level", move |a| a.set_volume(&i, 0.0)));
    let i = own(id);
    v.push(item("Centre", move |a| a.set_pan(&i, 0.0)));
    let i = own(id);
    v.push(item("Usual width", move |a| a.set_strip(&i, json!({"width": 0}))));
    let w = t.width;
    v.push(item("Make them all this wide", move |a| {
        let ses = a.ses.clone();
        for s in ses.tracks.iter().chain(&ses.returns).filter(|s| s.width != w) {
            a.set_strip(&s.id, json!({"width": w}));
        }
    }));
    if !main {
        v.push(line());
        let ids = if app.is_sel(id) { app.sel.clone() } else { vec![own(id)] };
        let n = ids.len();
        v.push(item(&if n > 1 { format!("Delete {n} strips") } else { "Delete".into() }, move |a| a.delete_strips(ids.clone())).icon(ic::TRASH).hint(keys::shown(app, "delete")));
    }
    v
}

/// Running programs, each sent to this strip's own device when picked.
fn program_items(app: &App, id: &str) -> Vec<Item> {
    let Some(d) = app.own_device(id) else { return vec![] };
    let dir = if d.kind == "recording" { "input" } else { "output" };
    app.programs.iter().map(|p| {
        let now = if dir == "input" { &p.input_device } else { &p.output_device };
        let here = now.as_deref().is_some_and(|n| app.windows_id(n) == d.endpoint_id);
        let (exe, dev) = (p.exe.clone(), d.id.clone());
        item(&p.name, move |a| a.host_post("/program", json!({"exe": exe, "device_id": if here { Value::Null } else { json!(dev) }, "direction": dir}))).icon(ic::APP).tick(here)
    }).collect()
}

/// What a strip listens to, in words.
pub fn from_text(app: &App, s: &Strip) -> String {
    match &s.from {
        None => String::new(),
        Some(Source::Device { device }) if device == "asio" => card(&app.devices.asio_device),
        Some(Source::Device { device }) if device.starts_with("asio:") => card(&device[5..]),
        Some(Source::Device { device }) => {
            app.devices.devices.iter().find(|d| d.id == *device || d.name == *device).map(|d| d.name.clone()).unwrap_or_else(|| own(device).to_string())
        }
        Some(Source::Process { process }) => app.programs.iter().find(|p| p.exe.eq_ignore_ascii_case(process)).map(|p| p.name.clone()).unwrap_or_else(|| process.trim_end_matches(".exe").into()),
    }
}

/// An audio interface by its maker's name: "VB-Matrix VASIO-32" is "VB-Matrix".
fn card(driver: &str) -> String {
    let n = driver.split(' ').filter(|w| !w.to_ascii_uppercase().contains("ASIO")).collect::<Vec<_>>().join(" ");
    if n.is_empty() { "Audio interface".into() } else { n }
}

/// The Windows devices to choose from. The engine lists the audio interface among them too, under its
/// "asio:" mark; while the interface has its own part of the menu, that copy stays out.
pub fn windows<'a>(app: &'a App, flow: &'a str) -> impl Iterator<Item = &'a crate::model::Device> {
    let paths = &app.devices.paths;
    let own_part = !app.devices.asio_device.is_empty() && !(if flow == "render" { &paths.outputs } else { &paths.inputs }).is_empty();
    app.devices.devices.iter().filter(move |d| d.flow == flow && !(own_part && d.id.starts_with("asio:")))
}

/// The device Etcher made for a strip is kept by a mark that is not for reading.
pub fn own(device: &str) -> &str {
    if device.starts_with("etcher:") { "Own device" } else { device }
}

/// A device's name without the driver in brackets behind it. The full name is in the hint.
fn brief(n: &str) -> &str {
    n.split_once(" (").map(|x| x.0).filter(|x| !x.is_empty()).unwrap_or(n)
}

pub fn from_menu(app: &App, id: &str) -> Vec<Item> {
    let s = app.ses.clone();
    let Some(t) = s.strip(id) else { return vec![] };
    let (now, s0) = (t.from.clone(), app.devices.asio_device.clone());
    let set = |label: &str, to: Option<Source>, glyph: &'static str| {
        let whole_card = |s: &Option<Source>| matches!(s, Some(Source::Device { device }) if device == "asio" || device.strip_prefix("asio:") == Some(s0.as_str()));
        let (i, on) = (id.to_string(), now == to || (whole_card(&now) && whole_card(&to)));
        item(label, move |a| a.set_strip(&i, json!({"from": to, "input": ""}))).icon(glyph).tick(on)
    };
    let mut v = vec![set("Nothing", None, "")];
    if !app.devices.asio_device.is_empty() {
        v.push(head("Audio interface"));
        v.push(set(&app.devices.asio_device, Some(Source::Device { device: "asio".into() }), ic::SPEAKER));
    }
    if !app.programs.is_empty() {
        v.push(head("Programs"));
        v.extend(app.programs.iter().map(|p| set(&p.name, Some(Source::Process { process: p.exe.clone() }), ic::APP)));
    }
    for (flow, title, glyph) in [("capture", "Microphones and inputs", ic::MIC), ("render", "What another device plays", ic::SPEAKER)] {
        let list: Vec<_> = windows(app, flow).collect();
        if !list.is_empty() {
            v.push(head(title));
            v.extend(list.into_iter().map(|d| set(&d.name, Some(Source::Device { device: d.id.clone() }), glyph)));
        }
    }
    v
}

fn midi_from_menu(app: &App, id: &str, now: &str) -> Vec<Item> {
    let d = app.doc(crate::app::MIDI);
    let mut names = vec![(String::new(), "Every keyboard".to_string())];
    names.extend(d["inputs"].as_array().into_iter().flatten().filter_map(|x| x.as_str().or(x["name"].as_str())).map(|n| (n.to_string(), n.to_string())));
    names.into_iter().map(|(k, n)| {
        let (i, on) = (id.to_string(), k == now);
        item(&n, move |a| a.set_strip(&i, json!({"midi_from": k}))).icon(ic::PIANO).tick(on)
    }).collect()
}

fn channels(app: &App, s: &Strip) -> usize {
    match &s.from {
        Some(Source::Device { device }) if device == "asio" => app.devices.paths.inputs.iter().map(|p| p.first as usize + p.count as usize - 1).max().unwrap_or(8).max(8),
        Some(Source::Device { device }) => app.devices.devices.iter().find(|d| d.id == *device || d.name == *device).map(|d| d.channels as usize).unwrap_or(2),
        _ => 2,
    }
}

fn input_text(s: &str) -> String {
    match s {
        "" => "1/2".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        o => o.into(),
    }
}

fn input_menu(app: &App, id: &str, t: &Strip) -> Vec<Item> {
    let n = channels(app, t).min(64);
    let mut keys: Vec<(String, String)> = vec![];
    for i in (0..n.max(2)).step_by(2) {
        if i + 1 < n.max(2) {
            let k = format!("{}/{}", i + 1, i + 2);
            keys.push((if i == 0 { String::new() } else { k.clone() }, k));
        }
    }
    keys.push(("left".into(), "Left only".into()));
    keys.push(("right".into(), "Right only".into()));
    keys.extend((3..=n).map(|i| (i.to_string(), i.to_string())));
    keys.into_iter().map(|(k, label)| {
        let (i, on) = (id.to_string(), k == t.input);
        item(&label, move |a| a.set_strip(&i, json!({"input": k}))).tick(on)
    }).collect()
}

pub fn to_text(app: &App, kind: Kind, to: &str) -> String {
    let dev = |n: &str| {
        if let Some(d) = app.devices.devices.iter().find(|d| (d.id == n || d.name == n) && !d.id.starts_with("asio:")) {
            return d.name.clone();
        }
        // An audio interface's outputs are kept as "asio:<driver> 1/2"; that mark is not for reading.
        let Some(n) = n.strip_prefix("asio:") else { return own(n).to_string() };
        let first = n.rsplit(' ').next().and_then(|x| x.split('/').next()).and_then(|x| x.parse::<u16>().ok());
        let named = app.devices.paths.outputs.iter().find(|p| Some(p.first) == first && n.starts_with(&app.devices.asio_device));
        named.map(|p| p.name.clone()).unwrap_or_else(|| match n.rsplit_once(' ') {
            Some((driver, pair)) if first.is_some() => format!("{pair} {}", card(driver)),
            _ => card(n),
        })
    };
    match (kind, to) {
        (Kind::Main, "") => "No output".into(),
        (Kind::Main, "default") => "Usual output".into(),
        (Kind::Main, n) => dev(n.trim_start_matches("device:")),
        (_, "none") => "Sends only".into(),
        (_, "" | "master") => "Main".into(),
        (_, n) => n.strip_prefix("device:").map(dev).unwrap_or_else(|| app.ses.name_of(n).to_string()),
    }
}

pub fn to_menu(app: &App, id: &str) -> Vec<Item> {
    let s = app.ses.clone();
    let (Some(kind), Some(t)) = (s.kind(id), s.strip(id)) else { return vec![] };
    let set = |label: &str, to: String, glyph: &'static str| {
        let on = t.to == to || (kind != Kind::Main && to == "master" && t.to.is_empty());
        let i = id.to_string();
        item(label, move |a| a.set_strip(&i, json!({"to": to}))).icon(glyph).tick(on)
    };
    let main = kind == Kind::Main;
    let mut v = if main {
        vec![set("Usual output", "default".into(), ic::SPEAKER), set("No output", String::new(), "")]
    } else {
        vec![set("Main", "master".into(), ic::SPEAKER), set("Sends only", "none".into(), "")]
    };
    let name = |n: &str| if main { n.to_string() } else { format!("device:{n}") };
    if !app.devices.paths.outputs.is_empty() {
        v.push(head("Audio interface"));
        for p in &app.devices.paths.outputs {
            let k = if p.count > 1 { format!("{}/{}", p.first, p.first + 1) } else { p.first.to_string() };
            v.push(set(&p.name, name(&format!("asio:{} {k}", app.devices.asio_device)), ic::SPEAKER));
        }
    }
    v.push(head("Windows devices"));
    v.extend(windows(app, "render").map(|d| set(&d.name, name(&d.name), ic::SPEAKER)));
    v
}

fn cue_menu(app: &App) -> Vec<Item> {
    let now = app.set_text("cue_device");
    let mut v = vec![item("Same as main", |a| a.change("cue_device", json!(""))).tick(now.is_empty())];
    v.extend(app.devices.devices.iter().filter(|d| d.flow == "render").map(|d| {
        let n = d.name.clone();
        item(&to_text(app, Kind::Main, &d.name), move |a| a.change("cue_device", json!(n))).icon(ic::HEADPHONES).tick(now == d.name)
    }));
    v
}

fn send_menu(app: &App, id: &str, to: &str) -> Vec<Item> {
    let sn = app.ses.strip(id).and_then(|s| s.sends.get(to)).copied();
    let (a1, b1) = (id.to_string(), to.to_string());
    let (a2, b2) = (id.to_string(), to.to_string());
    let (a3, b3) = (id.to_string(), to.to_string());
    let (a4, b4) = (id.to_string(), to.to_string());
    let (pre, off) = sn.map(|s| (s.pre, s.off)).unwrap_or_default();
    vec![
        item("On", move |a| a.send_flag(&a1, &b1, None, Some(!off))).tick(sn.is_some() && !off).when(sn.is_some()),
        item("Before the fader", move |a| a.send_flag(&a2, &b2, Some(!pre), None)).tick(pre).when(sn.is_some()),
        line(),
        item("Full level", move |a| a.set_send(&a3, &b3, Some(0.0))),
        item("Remove", move |a| a.set_send(&a4, &b4, None)).icon(ic::CLOSE).when(sn.is_some()),
    ]
}

pub fn clip_menu(app: &App, track: &str, slot: usize) -> Vec<Item> {
    let s = app.ses.clone();
    let Some(t) = s.strip(track) else { return vec![] };
    let own = || (track.to_string(), slot);
    let Some(Some(c)) = t.clips.get(slot) else {
        let (tr, sl) = own();
        let rec = t.arm;
        return vec![
            item("Choose a sound", move |a| {
                a.slot = Some((tr.clone(), sl));
                a.saved.browser = true;
                a.saved.browser_tab = "sounds".into();
            }).icon(ic::MUSIC),
            { let (tr, sl) = own(); item("Record here", move |a| a.post("/app/clips/press", json!({"track": tr, "slot": sl}))).icon(ic::REC).when(rec) },
        ];
    };
    let set = |label: &str, body: Value, on: bool| {
        let (tr, sl) = own();
        item(label, move |a| a.set_clip(&tr, sl, body.clone())).tick(on)
    };
    let modes = [("trigger", "Play from the start"), ("toggle", "Press to play, press to stop"), ("gate", "Play while held"), ("repeat", "Restart while held")];
    let (tr, sl) = own();
    let name = c.name.clone();
    let mut v = vec![item("Rename", move |a| a.start_rename(format!("clip:{tr}:{sl}"), &name)).icon(ic::EDIT)];
    let (tr, sl) = own();
    v.push(more("Colour", colour_menu(&c.color, move |a, k| a.set_clip(&tr, sl, json!({"color": k})))).dot(parse_colour(&c.color).unwrap_or(pal().blue)));
    v.push(more("When pressed", modes.iter().map(|(k, n)| set(n, json!({"mode": k}), c.mode == *k)).collect()));
    v.push(set("Loop", json!({"loop": !c.looped}), c.looped).stay());
    v.push(line());
    let (tr, sl) = own();
    v.push(item("Edit the sound", move |a| {
        a.slot = Some((tr.clone(), sl));
        a.saved.clip = true;
    }).icon(ic::WAVE));
    if let Some(free) = (slot + 1..slot + 512).find(|i| t.clips.get(*i).is_none_or(|c| c.is_none())) {
        let (tr, sl) = own();
        v.push(item("Duplicate", move |a| a.post("/app/clips/move", json!({"track": tr, "slot": sl, "to_track": tr, "to_slot": free, "copy": true}))));
    }
    let (tr, sl) = own();
    v.push(item("Delete", move |a| a.post("/app/clips/remove", json!({"track": tr, "slot": sl}))).icon(ic::TRASH));
    v
}

pub fn scene_menu(app: &App, n: usize) -> Vec<Item> {
    let sc = app.ses.scenes.get(n).cloned().unwrap_or_default();
    let name = scene_name(&sc.name, n);
    let post = |label: &str, path: &'static str| item(label, move |a| a.post(path, json!({"row": n})));
    vec![
        post("Play this row", "/app/clips/scene").icon(ic::PLAY),
        item("Rename", move |a| a.start_rename(format!("scene:{n}"), &name)).icon(ic::EDIT),
        more("Colour", colour_menu(&sc.color, move |a, k| a.post("/app/clips/scene/set", json!({"row": n, "color": k})))),
        line(),
        post("Insert a row here", "/app/clips/scene/insert").icon(ic::PLUS),
        post("Duplicate", "/app/clips/scene/duplicate"),
        item("Delete", move |a| delete_scene(a, n)).icon(ic::TRASH),
    ]
}

pub fn scene_name(name: &str, n: usize) -> String {
    if name.is_empty() { format!("Scene {}", n + 1) } else { name.to_string() }
}

/// Marks a drop target while something is carried over it. True when it is under the pointer.
pub fn target_edge(ui: &Ui, r: Rect, radius: f32) -> bool {
    let over = ui.rect_contains_pointer(r);
    if over {
        ui.painter().rect_stroke(r, kit::cr(radius), edge(pal().lavender), StrokeKind::Inside);
    }
    over
}

// ---- drawing ----

/// Shared by every strip in one frame.
struct Grid {
    rows: Rows,
    returns: Vec<(String, String)>,
    scenes: usize,
    /// How far the clip rows are scrolled.
    off: f32,
    /// The rows that fit in this window.
    show: layout::Show,
}

pub fn show(app: &mut App, ui: &mut Ui, r: Rect) {
    let shown = layout::fit(&app.saved.show, app.ses.returns.len(), r.height() - 10.0);
    let need = layout::rows_min(&shown, app.ses.returns.len());
    if need > r.height() - 10.0 {
        crate::overlay::scroll_view(ui, r, "session-tall", |ui, o, w| {
            strips(app, ui, Rect::from_min_size(o, vec2(w, need + 10.0)), shown);
            need + 10.0
        });
    } else {
        strips(app, ui, r, shown);
    }
}

/// The width a strip needs to show its name, its clips, its input and its output in full.
fn needs(app: &App, p: &egui::Painter, kind: Kind, s: &Strip, clips: bool) -> f32 {
    // What a dropdown puts around its words, see `kit::drop`.
    let drop = |v: &str| kit::width(p, brief(v), f(12.0)) + 25.0;
    let icon = if strip_icon(&s.icon).is_empty() { 0.0 } else { 20.0 };
    let fold = if kind == Kind::Group { 20.0 } else { 0.0 };
    let name = if kind == Kind::Main { 0.0 } else { kit::width(p, &s.name, fb(13.0)) + 9.0 + icon + fold };
    let from = match kind {
        Kind::Audio => drop(&from_text(app, s)),
        Kind::Midi => drop(if s.midi_from.is_empty() { "Every keyboard" } else { &s.midi_from }),
        Kind::Main => drop(&app.set_text("cue_device")),
        Kind::Return => app.own_device(&s.id).map_or(0.0, |d| kit::width(p, &d.name, f(12.0)) + 8.0),
        Kind::Group => 0.0,
    };
    // The play button, then the clip's name, see `slot`.
    let clips = if clips { s.clips.iter().flatten().map(|k| kit::width(p, &k.name, f(12.0)) + 25.0).fold(0.0, f32::max) } else { 0.0 };
    // One more, so rounding never costs a letter.
    name.max(clips).max(from).max(drop(&to_text(app, kind, &s.to))) + 2.0 * PAD + 1.0
}

fn usual(app: &App, p: &egui::Painter, list: &[(Kind, Strip)], clips: bool) -> f32 {
    layout::strip_usual(list.iter().map(|(k, s)| needs(app, p, *k, s, clips)))
}

fn each(list: &[(Kind, Strip)], usual: f32) -> Vec<f32> {
    list.iter().map(|(_, s)| layout::strip_width(s.width, usual)).collect()
}

fn widths(list: &[(Kind, Strip)], usual: f32) -> f32 {
    list.iter().map(|(_, s)| layout::strip_width(s.width, usual) + GAP).sum::<f32>() - if list.is_empty() { 0.0 } else { GAP }
}

fn strips(app: &mut App, ui: &mut Ui, r: Rect, show: layout::Show) {
    let ses = app.ses.clone();
    let tracks: Vec<(Kind, Strip)> = ses.shown_tracks().into_iter().map(|(k, s)| (k, s.clone())).collect();
    let returns: Vec<(Kind, Strip)> = if app.saved.returns { ses.returns.iter().map(|s| (Kind::Return, s.clone())).collect() } else { vec![] };
    let ret_std = usual(app, ui.painter(), &returns, false);
    let main_std = needs(app, ui.painter(), Kind::Main, &ses.master, false).ceil().clamp(layout::MAIN_STD, layout::STRIP_FIT);
    let main_w = layout::strip_width(ses.master.width, main_std).max(main_std);
    let left = r.width() - main_w - GAP;
    // Clip names widen the tracks only while a whole track still fits beside a return.
    let room = left - if returns.is_empty() { 0.0 } else { ret_std + GAP };
    let mut tr_std = usual(app, ui.painter(), &tracks, show.clips);
    if tr_std > room {
        tr_std = usual(app, ui.painter(), &tracks, false);
    }
    let want = widths(&returns, ret_std);
    let least = 180.0f32.min(left * 0.4);
    let ret_w = if returns.is_empty() { 0.0 } else {
        let auto = want.min((left - widths(&tracks, tr_std) - 2.0 * GAP - 40.0).max(left * 0.4));
        let asked = if app.saved.returns_w > 0.0 { app.saved.returns_w.clamp(least.min(want), want.min(left - 180.0).max(1.0)) } else { auto };
        // Whole strips only; what is left over goes to the tracks.
        layout::fit_whole(&each(&returns, ret_std), asked).1
    };
    // Room for the sideways scroll bar, the same under every strip.
    let h = r.height() - 10.0;
    let rows = layout::rows(h, &show, ses.returns.len(), app.saved.mixer_h);
    let scenes = ses.scene_count().max(ses.scenes.len()) + SPARE;
    let most = (scenes as f32 * rows.slot_h - (rows.slots.1 - rows.slots.0)).max(0.0);
    let key = nid("session", "rows");
    let mut off = ui.data(|d| d.get_temp::<f32>(key)).unwrap_or(0.0);
    let band = Rect::from_min_max(pos2(r.left(), r.top() + rows.slots.0), pos2(r.right(), r.top() + rows.slots.1));
    if show.clips && ui.rect_contains_pointer(band) {
        off -= ui.input(|i| if i.modifiers.any() { 0.0 } else { i.smooth_scroll_delta.y });
    }
    let off = off.clamp(0.0, most);
    ui.data_mut(|d| d.insert_temp(key, off));
    // Scrolls a whole row at a time, so the top and bottom rows are never cut.
    let off = (off / rows.slot_h).round() * rows.slot_h;
    let g = Grid { rows, returns: ses.returns.iter().map(|x| (x.id.clone(), x.name.clone())).collect(), scenes, off, show };

    let main = Rect::from_min_max(pos2(r.right() - main_w, r.top()), pos2(r.right(), r.top() + h));
    let ret = Rect::from_min_max(pos2(main.left() - GAP - ret_w, r.top()), pos2(main.left() - GAP, r.bottom()));
    let tr = Rect::from_min_max(r.min, pos2(if returns.is_empty() { main.left() } else { ret.left() } - GAP, r.bottom()));
    lane(app, ui, tr, "tracks", &tracks, tr_std, &g, h);
    if !returns.is_empty() {
        lane(app, ui, ret, "returns", &returns, ret_std, &g, h);
        let s = kit::splitter(ui, Rect::from_min_max(pos2(ret.left() - GAP, r.top()), pos2(ret.left(), r.top() + h)), nid("split", "returns"), false, "Returns width");
        kit::help(&s, || "Drag to give the returns more or less room. Double-click for the usual width.".into());
        if s.double_clicked() {
            app.saved.returns_w = 0.0;
        } else if let (true, Some(p)) = (s.dragged(), s.interact_pointer_pos()) {
            // From the pointer: the width moves a whole strip at a time, so small steps would be lost.
            app.saved.returns_w = (ret.right() - p.x - GAP / 2.0).clamp(least.min(want).max(1.0), want.max(1.0));
        }
    }
    strip(app, ui, main, Kind::Main, &ses.master, &g);
    if show.mixer && show.clips {
        // The gap over the mixer resizes it on every strip at once.
        let y = r.top() + g.rows.volume.0;
        let s = kit::splitter(ui, Rect::from_min_max(pos2(r.left(), y - 8.0), pos2(r.right(), y)), nid("split", "mixer"), true, "Mixer height");
        kit::help(&s, || "Drag to make the mixer taller or shorter. Double-click for the usual height.".into());
        if s.double_clicked() {
            app.saved.mixer_h = crate::app::Saved::default().mixer_h;
        } else if s.dragged() {
            app.saved.mixer_h = (g.rows.fader.1 - g.rows.volume.0 - s.drag_delta().y).clamp(layout::MIXER_MIN, layout::MIXER_MAX);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn lane(app: &mut App, ui: &mut Ui, r: Rect, name: &str, list: &[(Kind, Strip)], usual: f32, g: &Grid, h: f32) {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(("lane", name)));
    child.set_clip_rect(r.intersect(ui.clip_rect()));
    let tracks = name == "tracks";
    let mut wide = each(list, usual);
    // Held still while the mouse is down, or a strip being resized would chase its own edge.
    let key = nid("lane-extra", name);
    let held = ui.input(|i| i.pointer.primary_down()).then(|| ui.data(|d| d.get_temp::<f32>(key))).flatten();
    let extra = held.unwrap_or_else(|| layout::stretch(&wide, r.width()));
    ui.data_mut(|d| d.insert_temp(key, extra));
    wide.iter_mut().for_each(|w| *w += extra);
    let all = layout::scroll_len(&wide, if tracks { GAP + 40.0 } else { 0.0 }, r.width());
    egui::ScrollArea::horizontal().id_salt(name).auto_shrink(false).show(&mut child, |ui| {
        let o = ui.max_rect().min;
        ui.allocate_rect(Rect::from_min_size(o, vec2(all, h)), Sense::hover());
        if tracks {
            let free = Rect::from_min_max(pos2(o.x + all.min(r.width()), o.y), pos2(r.right(), o.y + h));
            if free.width() > 4.0 {
                let e = ui.interact(free, nid("session", "free"), Sense::click());
                on_right(app, &e, |a| vec![entry(a, "new_audio"), entry(a, "new_midi"), entry(a, "new_return")]);
                if e.clicked() {
                    app.sel.clear();
                }
                match app.carry.clone() {
                    Some(Carry::Device(s)) if target_edge(ui, free, kit::r_card()) => {
                        app.drop = Some(Rc::new(move |a| {
                            let s = s.clone();
                            a.post_then("/app/session/add", json!({"kind": "track"}), move |a, v| if let Some(id) = v["id"].as_str() { a.add_step(id, s, None) });
                        }));
                    }
                    _ => {}
                }
            }
        }
        // The strip nearest the left edge starts exactly on it.
        let off = r.left() - o.x;
        let mut x = r.left() - layout::rest(&wide, off);
        for ((kind, s), &w) in list.iter().zip(&wide) {
            let at = Rect::from_min_size(pos2(x, o.y), vec2(w, h));
            // A strip shows whole or not at all, save one too wide for the room or being resized.
            let first = (x - r.left()).abs() < 0.5;
            let resizing = ui.ctx().is_being_dragged(nid("width", &s.id));
            let show = first || resizing || (x > r.left() && at.right() <= r.right() + 0.5);
            if show {
                strip(app, ui, at, *kind, s, g);
            }
            let edge_at = Rect::from_min_max(at.right_top(), pos2(at.right() + GAP, at.bottom()));
            if show {
                let sp = kit::splitter(ui, edge_at, nid("width", &s.id), false, "Strip width");
                if sp.double_clicked() {
                    app.set_strip(&s.id, json!({"width": 0}));
                } else if let (true, Some(p)) = (sp.dragged() && sp.drag_delta().x != 0.0, sp.interact_pointer_pos()) {
                    // From the pointer, not from the last step: the width skips what no name fits in.
                    app.set_strip(&s.id, json!({"width": layout::strip_dragged(p.x - GAP / 2.0 - x - extra, usual) as u32}));
                }
            }
            x += w + GAP;
        }
        if tracks && x + 32.0 <= r.right() + 0.5 {
            let b = kit::icon(ic::PLUS, "Add a track").quiet().size(17.0).show(ui, Rect::from_min_size(pos2(x, o.y), vec2(32.0, 32.0)), nid("session", "add"));
            kit::help(&b, || "Add a track or a return".into());
            if b.clicked() {
                let v = vec![entry(app, "new_audio"), entry(app, "new_midi"), entry(app, "new_return")];
                app.menu = Some(Menu::under(b.rect, v));
            }
        }
    });
}

fn strip(app: &mut App, ui: &mut Ui, r: Rect, kind: Kind, s: &Strip, g: &Grid) {
    let c = pal();
    let id = s.id.as_str();
    let col = strip_colour(s);
    let sel = app.is_sel(id);
    let w = &g.rows;
    let main = kind == Kind::Main;
    let narrow = r.width() < layout::NARROW;
    let body = ui.interact(r, nid("strip", id), Sense::click());
    if body.clicked() {
        let m = ui.input(|i| i.modifiers);
        app.pick(id, m.command, m.shift);
    }
    on_right(app, &body, |a| strip_menu(a, id));
    let p = ui.painter();
    p.rect(r, kit::cr(kit::r_card()), c.base, edge(if sel { c.lavender } else if body.hovered() { c.s2 } else { c.s1 }), StrokeKind::Inside);

    heading(app, ui, r, kind, s, col, w);
    if g.show.clips {
        slots(app, ui, r, kind, s, g);
    }
    if g.show.io && !narrow {
        routing(app, ui, r, kind, s, w);
    }
    if g.show.sends && !main {
        let across = w.across.max(1);
        for (i, (to, name)) in g.returns.iter().enumerate() {
            let Some(rr) = w.sends.get(i / across) else { break };
            let full = row(r, *rr);
            let cw = (full.width() - (across - 1) as f32 * 4.0) / across as f32;
            let at = Rect::from_min_size(pos2(full.left() + (i % across) as f32 * (cw + 4.0), full.top()), vec2(cw, full.height()));
            let short = across > 1 || narrow;
            if to != id {
                send(app, ui, at, s, to, i, name, short);
            } else {
                no_send(ui, at, id, i, name, short);
            }
        }
    }
    if g.show.delay && !main {
        let at = row(r, w.delay);
        let shown = format!("{:.1} ms", s.delay_ms);
        let (resp, v) = kit::number(ui, at, nid(id, "delay"), s.delay_ms, (0.0, 1000.0), 0.0, 0.1, &shown, "Delay");
        kit::help(&resp, || format!("{} waits this long, to line it up with a picture or another track.", s.name));
        if let Some(v) = v {
            app.set_strip(id, json!({"delay_ms": v}));
        }
    }
    if g.show.mixer {
        mixer(app, ui, r, kind, s, w, narrow);
    }
    if g.show.effort {
        let load = app.levels.get(id).map(|l| l.perf).unwrap_or(0.0);
        let at = row(r, w.effort);
        let p = ui.painter();
        // Nothing to see until a track costs enough to matter.
        if load > 0.05 {
            let hot = if load > 0.8 { c.red } else if load > 0.5 { c.peach } else { c.blue };
            kit::fill(p, Rect::from_min_size(at.min, vec2(at.width() * load.min(1.0), at.height())), 2.0, hot);
        }
        let hit = ui.interact(at.expand2(vec2(0.0, 4.0)), nid(id, "effort"), Sense::hover());
        kit::help(&hit, || format!("{} uses {:.0}% of the time there is to work out each slice of sound.", s.name, load * 100.0));
    }
    // Things carried onto a strip.
    match app.carry.clone() {
        Some(Carry::Device(step)) if target_edge(ui, r, kit::r_card()) => {
            let i = id.to_string();
            app.drop = Some(Rc::new(move |a| a.add_step(&i, step.clone(), None)));
        }
        Some(Carry::Step(from)) if app.chain_of(id).is_some_and(|c| c != from.0) && target_edge(ui, r, kit::r_card()) => {
            let chain = app.chain_of(id).unwrap_or_default();
            let n = app.fx.chain(&chain).map(|c| c.effects.len()).unwrap_or(0);
            app.drop = Some(Rc::new(move |a| a.move_step(from.clone(), chain.clone(), vec![], n)));
        }
        Some(Carry::Strip(from)) if from != id && !main && ui.rect_contains_pointer(r) => {
            let list = if kind == Kind::Return { &app.ses.returns } else { &app.ses.tracks };
            let same = (app.ses.kind(&from) == Some(Kind::Return)) == (kind == Kind::Return);
            let spot = |x: &str| list.iter().position(|t| t.id == x || t.group.as_deref() == Some(x));
            if let (true, Some(a0), Some(b0)) = (same, spot(&from), spot(id)) {
                let x = if b0 > a0 { r.right() + GAP / 2.0 } else { r.left() - GAP / 2.0 };
                ui.painter().vline(x, r.y_range(), egui::Stroke::new(3.0, c.lavender));
                app.drop = Some(Rc::new(move |a| a.move_strip(&from, b0 as i32 - a0 as i32)));
            }
        }
        _ => {}
    }
}

fn heading(app: &mut App, ui: &mut Ui, r: Rect, kind: Kind, s: &Strip, col: Color32, w: &Rows) {
    let c = pal();
    let id = s.id.as_str();
    let at = Rect::from_min_max(pos2(r.left() + PAD, r.top() + w.head.0 + 4.0), pos2(r.right() - PAD, r.top() + w.head.1));
    if let Some(done) = app.rename_box(ui, at, &format!("strip:{id}")) {
        if let Some(n) = done {
            if n != s.name {
                app.rename_strip(id, &n);
            }
        }
        return;
    }
    let resp = ui.interact(at, nid(id, "name"), Sense::click_and_drag());
    let name = if kind == Kind::Main { "Main" } else { s.name.as_str() };
    let mut x = at.left();
    let mut cut = false;
    {
        let p = ui.painter();
        // A bar of the strip's colour, so it can be found at a glance.
        kit::fill(p, Rect::from_min_size(pos2(x, at.top() + 4.0), vec2(4.0, at.height() - 8.0)), 2.0, col);
        x += 9.0;
        let glyph = strip_icon(&s.icon);
        if r.width() >= 96.0 && kind != Kind::Main && !glyph.is_empty() {
            p.text(pos2(x, at.center().y), Align2::LEFT_CENTER, glyph, f(14.0), mix(col, c.text, 0.25));
            x += 20.0;
        }
        let fold = if kind == Kind::Group { 20.0 } else { 0.0 };
        cut |= kit::text(p, Rect::from_min_max(pos2(x, at.top()), pos2(at.right() - fold, at.bottom())), Align2::LEFT_CENTER, name, fb(13.0), c.text);
    }
    if kind == Kind::Group {
        let b = Rect::from_min_max(pos2(at.right() - 20.0, at.top()), at.max);
        let shut = s.collapsed;
        let e = kit::icon(if shut { ic::RIGHT } else { ic::DOWN }, "Fold group").quiet().show(ui, b, nid(id, "fold"));
        kit::help(&e, || if shut { "Show the tracks in this group".into() } else { "Hide the tracks in this group".into() });
        if e.clicked() {
            app.set_strip(id, json!({"collapsed": !shut}));
        }
    }
    kit::help(&resp, || {
        let dev = app.own_device(id).map(|d| format!(" Shows in Windows as {}.", d.name)).unwrap_or_default();
        if cut || !dev.is_empty() { format!("{name}.{dev}") } else { "Click to choose it, drag to move it, double-click to rename it.".into() }
    });
    if resp.double_clicked() && kind != Kind::Main {
        app.start_rename(format!("strip:{id}"), &s.name);
    } else if resp.clicked() {
        let m = ui.input(|i| i.modifiers);
        app.pick(id, m.command, m.shift);
    } else if resp.drag_started() && kind != Kind::Main {
        app.pick(id, false, false);
        app.carry = Some(Carry::Strip(id.into()));
    }
    on_right(app, &resp, |a| strip_menu(a, id));
}

fn slots(app: &mut App, ui: &mut Ui, r: Rect, kind: Kind, s: &Strip, g: &Grid) {
    let c = pal();
    let w = &g.rows;
    let id = s.id.as_str();
    let band = row(r, w.slots);
    let clip = band.intersect(ui.clip_rect());
    let first = (g.off / w.slot_h).floor() as usize;
    let last = (((g.off + band.height()) / w.slot_h).ceil() as usize).min(g.scenes);
    if clip.is_positive() {
        let mut kid = ui.new_child(egui::UiBuilder::new().max_rect(band).id_salt(("slots", id)));
        kid.set_clip_rect(clip);
        for n in first..last {
            let y = (band.top() + n as f32 * w.slot_h - g.off).round();
            let at = Rect::from_min_size(pos2(band.left(), y), vec2(band.width(), w.slot_h - 2.0));
            match kind {
                Kind::Audio | Kind::Midi => slot(app, &mut kid, at, s, n),
                Kind::Main => scene(app, &mut kid, at, n),
                Kind::Group => {
                    // How many clips the group's row holds.
                    let on: Vec<Color32> = app.ses.tracks.iter().filter(|t| t.group.as_deref() == Some(id)).filter(|t| t.clips.get(n).is_some_and(|c| c.is_some())).map(strip_colour).collect();
                    for (i, col) in on.iter().take(12).enumerate() {
                        kit::fill(kid.painter(), Rect::from_min_size(pos2(at.left() + 6.0 + i as f32 * 9.0, at.center().y - 3.0), vec2(6.0, 6.0)), 3.0, *col);
                    }
                }
                Kind::Return => {}
            }
        }
    }
    // Stop.
    let at = row(r, w.stop);
    let level = app.levels.get(id).map(|l| l.slot).unwrap_or(-1);
    match kind {
        Kind::Audio | Kind::Midi => {
            let label = if level >= 0 { format!("{}", level + 1) } else { String::new() };
            let b = kit::icon(ic::STOP, "Stop this track's clip").quiet().show(ui, at, nid(id, "stop"));
            if level >= 0 {
                kit::text(ui.painter(), at.shrink2(vec2(6.0, 0.0)), Align2::RIGHT_CENTER, &label, f(11.0), c.green);
            }
            kit::help(&b, || if level >= 0 { format!("Stop the clip in row {}", level + 1) } else { "Stop the clip playing on this track".into() });
            if b.clicked() {
                app.post("/app/clips/stop", json!({"track": id}));
            }
        }
        Kind::Main => {
            let b = kit::btn("Stop clips").icon(ic::STOP).size(12.0).show(ui, at, nid(id, "stop"));
            kit::help(&b, || tip(app, "stop_clips", "Stop every clip"));
            if b.clicked() {
                app.post("/app/clips/stop", json!({}));
            }
        }
        _ => {}
    }
}

fn slot(app: &mut App, ui: &mut Ui, r: Rect, s: &Strip, n: usize) {
    let c = pal();
    let id = s.id.as_str();
    let key = format!("{id}:{n}");
    let clip = s.clips.get(n).and_then(|c| c.as_ref());
    if let Some(done) = app.rename_box(ui, r, &format!("clip:{key}")) {
        if let Some(name) = done {
            app.set_clip(id, n, json!({"name": name}));
        }
        return;
    }
    let me = (id.to_string(), n);
    let resp = ui.interact(r, nid("slot", &key), Sense::click_and_drag());
    let chosen = app.slot.as_ref() == Some(&me);
    let playing = app.playing(id, n);
    let go = Rect::from_min_size(r.min, vec2(20.0, r.height()));
    let rad = 5.0;
    if let Some(k) = clip {
        let col = parse_colour(&k.color).unwrap_or_else(|| strip_colour(s));
        let p = ui.painter();
        kit::fill(p, r, rad, mix(c.s0, col, 0.26));
        if playing {
            let pos = app.levels.get(id).filter(|l| l.slot == n as i64).map(|l| l.pos).unwrap_or(0.0).clamp(0.0, 1.0);
            kit::fill(p, Rect::from_min_max(pos2(r.left() + 3.0, r.bottom() - 4.0), pos2(r.left() + 3.0 + (r.width() - 6.0) * pos, r.bottom() - 2.0)), 1.0, c.green);
        }
        p.text(go.center() + vec2(1.0, 0.0), Align2::CENTER_CENTER, ic::PLAY, f(12.0), if playing { c.green } else { mix(col, c.text, 0.3) });
        let cut = kit::text(p, Rect::from_min_max(pos2(go.right() + 1.0, r.top()), pos2(r.right() - 4.0, r.bottom())), Align2::LEFT_CENTER, &k.name, f(12.0), c.text);
        kit::edge_for(ui, r, rad, &resp, if chosen { Some(c.lavender) } else if playing { Some(c.green) } else { None });
        let b = ui.interact(go, nid("go", &key), Sense::click_and_drag());
        let fire = b.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed());
        kit::help(&b, || format!("Play {}", k.name));
        kit::help(&resp, || if cut { k.name.clone() } else { "Click to choose it, double-click to edit it, drag to move it.".into() });
        if fire {
            app.post("/app/clips/press", json!({"track": id, "slot": n}));
        }
        if k.mode == "gate" || k.mode == "repeat" {
            let held = nid("held", &key);
            let was = ui.data(|d| d.get_temp::<bool>(held)).unwrap_or(false);
            let now = b.is_pointer_button_down_on();
            if was && !now {
                app.post("/app/clips/release", json!({"track": id, "slot": n}));
            }
            ui.data_mut(|d| d.insert_temp(held, now));
        }
    } else {
        let hot = resp.hovered() || chosen;
        if s.arm {
            let b = ui.interact(go, nid("go", &key), Sense::click());
            ui.painter().text(go.center(), Align2::CENTER_CENTER, ic::REC, f(12.0), if b.hovered() { c.red } else { mix(c.red, c.s0, 0.4) });
            kit::help(&b, || "Record a clip here".into());
            if b.clicked() {
                app.post("/app/clips/press", json!({"track": id, "slot": n}));
            }
        }
        let p = ui.painter();
        kit::fill(p, Rect::from_min_max(pos2(r.left() + 2.0, r.bottom()), pos2(r.right() - 2.0, r.bottom() + 1.0)), 0.0, c.s0);
        if hot {
            kit::edge_for(ui, r, rad, &resp, chosen.then_some(c.lavender));
        }
    }
    if resp.clicked() {
        app.pick(id, false, false);
        app.slot = Some(me.clone());
    }
    if resp.double_clicked() {
        if clip.is_some() {
            app.saved.clip = true;
        } else {
            app.saved.browser = true;
            app.saved.browser_tab = "sounds".into();
        }
    }
    if resp.drag_started() && clip.is_some() {
        app.carry = Some(Carry::Clip(id.into(), n));
    }
    on_right(app, &resp, |a| clip_menu(a, id, n));
    match app.carry.clone() {
        Some(Carry::Clip(t, k)) if (t.as_str(), k) != (id, n) && target_edge(ui, r, rad) => {
            let copy = ui.input(|i| i.modifiers.command);
            app.drop = Some(Rc::new(move |a| a.post("/app/clips/move", json!({"track": t, "slot": k, "to_track": me.0, "to_slot": me.1, "copy": copy}))));
        }
        Some(Carry::Sound(file)) if target_edge(ui, r, rad) => {
            app.drop = Some(Rc::new(move |a| add_sound(a, &me.0, me.1, &file)));
        }
        _ => {}
    }
}

pub fn add_sound(a: &mut App, track: &str, slot: usize, file: &str) {
    let name = file.rsplit(['/', '\\']).next().unwrap_or(file).rsplit_once('.').map(|x| x.0).unwrap_or(file).to_string();
    a.post("/app/clips/add", json!({"track": track, "slot": slot, "file": file, "name": name}));
}

fn scene(app: &mut App, ui: &mut Ui, r: Rect, n: usize) {
    let c = pal();
    if n >= app.ses.scenes.len().max(app.ses.scene_count()) {
        return;
    }
    let sc = app.ses.scenes.get(n).cloned().unwrap_or_default();
    let name = scene_name(&sc.name, n);
    if let Some(done) = app.rename_box(ui, r, &format!("scene:{n}")) {
        if let Some(t) = done {
            app.post("/app/clips/scene/set", json!({"row": n, "name": t}));
        }
        return;
    }
    let resp = ui.interact(r, nid("scene", &n.to_string()), Sense::click());
    let col = parse_colour(&sc.color);
    let p = ui.painter();
    kit::fill(p, r, 5.0, col.map(|k| mix(c.s0, k, 0.26)).unwrap_or(c.s0));
    let go = Rect::from_min_size(r.min, vec2(20.0, r.height()));
    p.text(go.center() + vec2(1.0, 0.0), Align2::CENTER_CENTER, ic::PLAY, f(12.0), c.text);
    let cut = kit::text(p, Rect::from_min_max(pos2(go.right() + 1.0, r.top()), pos2(r.right() - 4.0, r.bottom())), Align2::LEFT_CENTER, &name, f(12.0), c.text);
    kit::edge_for(ui, r, 5.0, &resp, (app.scene == Some(n)).then_some(c.lavender));
    let b = ui.interact(go, nid("scene-go", &n.to_string()), Sense::click());
    kit::help(&b, || format!("Play every clip in {name}"));
    kit::help(&resp, || if cut { name.clone() } else { "Double-click to rename it. The arrow plays the whole row.".into() });
    if b.clicked() {
        app.scene = Some(n);
        app.post("/app/clips/scene", json!({"row": n}));
    } else if resp.double_clicked() {
        app.rename = Some(Rename { what: format!("scene:{n}"), text: name, fresh: true });
    } else if resp.clicked() {
        app.scene = Some(n);
    }
    on_right(app, &resp, |a| scene_menu(a, n));
    on_right(app, &b, |a| scene_menu(a, n));
}

fn routing(app: &mut App, ui: &mut Ui, r: Rect, kind: Kind, s: &Strip, w: &Rows) {
    let c = pal();
    let id = s.id.as_str();
    let (a, b, t) = (row(r, w.from), row(r, w.channel), row(r, w.to));
    let say = |ui: &Ui, r: Rect, words: &str| {
        kit::text(ui.painter(), r.shrink2(vec2(8.0, 0.0)), Align2::LEFT_CENTER, words, f(12.0), c.dim);
    };
    match kind {
        Kind::Audio => {
            let v = from_text(app, s);
            let d = kit::drop(ui, a, nid(id, "from"), brief(&v), "No input", "Audio from");
            kit::help(&d, || if v.is_empty() { "Choose what this track listens to: a program, a microphone or your interface.".into() } else { format!("Listening to {v}") });
            if d.clicked() {
                app.ask_host();
                app.menu = Some(Menu::under(a, from_menu(app, id)));
            }
            // Channel, and when it can be heard.
            let half = b.width() - 34.0;
            let (l, m) = (Rect::from_min_size(b.min, vec2(half, b.height())), Rect::from_min_max(pos2(b.left() + half + 4.0, b.top()), b.max));
            let ch = kit::drop(ui, l, nid(id, "input"), &if s.from.is_some() { input_text(&s.input) } else { String::new() }, "-", "Input channel");
            kit::help(&ch, || "Which channels of that input to use".into());
            if ch.clicked() {
                app.menu = Some(Menu::under(l, input_menu(app, id, s)));
            }
            let on = s.monitor;
            let mo = kit::icon(ic::HEADPHONES, "Pass the input on").lit(on, c.sky).show(ui, m, nid(id, "monitor"));
            kit::help(&mo, || if on { "Heard: this track passes its input on. Click to stop.".into() } else { "Silent: the input is not passed on. Click to hear it.".into() });
            if mo.clicked() {
                app.flip(id, "monitor", true);
            }
        }
        Kind::Midi => {
            let d = kit::drop(ui, a, nid(id, "from"), &s.midi_from, "Every keyboard", "Notes from");
            kit::help(&d, || "Which keyboard plays this track".into());
            if d.clicked() {
                app.need(crate::app::MIDI);
                app.menu = Some(Menu::under(a, midi_from_menu(app, id, &s.midi_from)));
            }
            let ch = if s.midi_channel == 0 { "Every channel".to_string() } else { format!("Channel {}", s.midi_channel) };
            let d = kit::drop(ui, b, nid(id, "input"), &ch, "", "Keyboard channel");
            if d.clicked() {
                let v = (0..=16u8).map(|n| {
                    let i = id.to_string();
                    item(&if n == 0 { "Every channel".into() } else { format!("Channel {n}") }, move |a| a.set_strip(&i, json!({"midi_channel": n}))).tick(n == s.midi_channel)
                }).collect();
                app.menu = Some(Menu::under(b, v));
            }
        }
        Kind::Main => {
            say(ui, a, "Listen through");
            let cue = app.set_text("cue_device");
            let d = kit::drop(ui, b, nid(id, "cue"), brief(&cue), "Same as main", "Listen through");
            kit::help(&d, || if cue.is_empty() { "Where previews and soloed sounds play".into() } else { format!("Previews and soloed sounds play through {cue}") });
            if d.clicked() {
                app.menu = Some(Menu::under(b, cue_menu(app)));
            }
        }
        Kind::Return => match app.own_device(id).map(|d| d.name.clone()) {
            Some(n) => {
                kit::text(ui.painter(), a.shrink2(vec2(4.0, 0.0)), Align2::LEFT_CENTER, &n, f(12.0), c.dim);
                let e = ui.interact(a, nid(id, "own"), Sense::hover());
                kit::help(&e, || format!("Windows shows this return as the microphone {n}. Pick it in Discord or OBS."));
            }
            None => {
                let e = kit::btn("Make a device").size(11.0).enabled(app.host_ok).show(ui, a, nid(id, "own"));
                kit::help(&e, || if app.host_ok { "Adds a microphone to Windows that carries this return, for Discord or OBS.".into() } else { "The sound device part is not running yet.".into() });
                if e.clicked() {
                    app.make_device(id);
                }
            }
        },
        Kind::Group => {
            let n = app.ses.tracks.iter().filter(|t| t.group.as_deref() == Some(id)).count();
            say(ui, a, &format!("{n} track{}", if n == 1 { "" } else { "s" }));
        }
    }
    let v = to_text(app, kind, &s.to);
    let d = kit::drop(ui, t, nid(id, "to"), brief(&v), "", "Audio to");
    kit::help(&d, || format!("Goes to {v}"));
    if d.clicked() {
        app.menu = Some(Menu::under(t, to_menu(app, id)));
    }
}

/// A level without a needless ".0", so sends side by side are written the same way.
fn whole(db: f32) -> String {
    let t = db_text(db);
    match t.strip_suffix(".0") {
        Some("-0") => "0".into(),
        Some(n) => n.to_string(),
        None => t,
    }
}

#[allow(clippy::too_many_arguments)]
fn send(app: &mut App, ui: &mut Ui, r: Rect, s: &Strip, to: &str, i: usize, name: &str, short: bool) {
    let c = pal();
    let id = s.id.as_str();
    let sn = s.sends.get(to).copied();
    let live = sn.is_some_and(|x| !x.off && x.level > 0.0);
    let level = sn.map(|x| db(x.level)).unwrap_or(-60.0);
    let pos = crate::model::fader_pos(level) / crate::model::fader_pos(0.0).max(0.01);
    let col = app.ses.strip(to).map(strip_colour).unwrap_or(c.blue);
    let l = letter(i).to_string();
    let label = if short { l.clone() } else { format!("{l} {}", short_return(name)) };
    let mut shown = if sn.is_none() || level <= -59.9 { String::new() } else { whole(level) };
    if !short && kit::width(ui.painter(), &label, fb(11.0)) + kit::width(ui.painter(), &shown, f(11.0)) + 17.0 > r.width() {
        // A long name keeps its letters; the level gives up its decimal.
        shown = format!("{level:.0}").replace("-0", "0");
    }
    let (resp, v) = kit::bar(ui, r, nid(id, &format!("send:{to}")), pos.clamp(0.0, 1.0), 0.0, col, &label, &shown, live, &format!("{} to {name}", s.name));
    kit::help(&resp, || {
        let state = match sn {
            None => "nothing sent".to_string(),
            Some(x) if x.off => "switched off".into(),
            Some(x) => format!("{} dB{}", db_text(level), if x.pre { ", before the fader" } else { "" }),
        };
        format!("{} to {name}: {state}. Drag to change it, right-click for more.", s.name)
    });
    if let Some(v) = v {
        let d = crate::model::fader_db(v * crate::model::fader_pos(0.0));
        app.set_send(id, to, if v <= 0.001 { None } else { Some(d) });
    }
    on_right(app, &resp, |a| send_menu(a, id, to));
    learnable(app, ui, r, target(id, &format!("send:{to}")), &format!("{} to {name}", s.name));
}

/// The row a return has for itself: there to keep the rows lined up, and plainly off.
fn no_send(ui: &mut Ui, r: Rect, id: &str, i: usize, name: &str, short: bool) {
    let c = pal();
    let l = letter(i).to_string();
    let label = if short { l } else { format!("{l} {}", short_return(name)) };
    let resp = ui.interact(r, nid(id, &format!("send:{id}")), Sense::hover());
    kit::fill(ui.painter(), r, kit::r_ctl(r.height()).min(5.0), mix(c.base, c.s0, 0.5));
    kit::text(ui.painter(), r.shrink2(vec2(6.0, 0.0)), Align2::LEFT_CENTER, &label, fb(11.0), c.dim);
    kit::help(&resp, || "A return can't send to itself.".into());
}

fn mixer(app: &mut App, ui: &mut Ui, r: Rect, kind: Kind, s: &Strip, w: &Rows, narrow: bool) {
    let c = pal();
    let id = s.id.as_str();
    let main = kind == Kind::Main;
    let level = db(s.volume);
    let lv = app.levels.get(id).cloned().unwrap_or_default();

    // Level in numbers, and the loudest it has been.
    let top = row(r, w.volume);
    let half = if narrow { top.width() } else { ((top.width() - 4.0) / 2.0).floor() };
    let vr = Rect::from_min_size(top.min, vec2(half, top.height()));
    let (resp, v) = kit::number(ui, vr, nid(id, "vol"), level, (-60.0, 6.0), 0.0, -0.1, &db_text(level), "Volume");
    kit::help(&resp, || format!("{} is at {} dB. Drag it, or click and type.", s.name, db_text(level)));
    if let Some(v) = v {
        app.set_volume(id, v);
    }
    if !narrow {
        let pr = Rect::from_min_max(pos2(vr.right() + 4.0, top.top()), top.max);
        let e = ui.interact(pr, nid(id, "peak"), Sense::click());
        let col = if lv.top > -0.1 { c.red } else if lv.top > -6.0 { c.yellow } else { c.dim };
        kit::fill(ui.painter(), pr, kit::r_ctl(pr.height()), c.crust);
        kit::text(ui.painter(), pr.shrink2(vec2(4.0, 0.0)), Align2::CENTER_CENTER, &db_text(lv.top), f(12.0), col);
        kit::edge_for(ui, pr, kit::r_ctl(pr.height()), &e, None);
        kit::help(&e, || format!("The loudest it has been. It sounds like {} LUFS now. Click to start again.", loud_text(lv.loud)));
        if e.clicked() {
            if let Some(l) = app.levels.get_mut(id) {
                l.top = -60.0;
            }
        }
    }

    // Meter and fader on the left, buttons on the right.
    let f0 = row(r, w.fader);
    let meter_w = if narrow { 10.0 } else { 14.0 };
    let mr = Rect::from_min_max(pos2(f0.left(), f0.top() + 8.0), pos2(f0.left() + meter_w, f0.bottom() - 8.0));
    kit::meter(ui.painter(), mr, lv.now, lv.hold);
    if lv.reduction > 0.3 {
        // How much a device is holding back.
        let h = (lv.reduction / 24.0).min(1.0) * mr.height();
        kit::fill(ui.painter(), Rect::from_min_size(pos2(mr.right() + 1.0, mr.top()), vec2(3.0, mr.height())), 1.0, c.crust);
        kit::fill(ui.painter(), Rect::from_min_size(pos2(mr.right() + 1.0, mr.top()), vec2(3.0, h)), 1.0, c.mauve);
    }
    let right = if narrow { 0.0 } else { (f0.width() * 0.46).floor().clamp(38.0, 84.0) };
    let fr = if narrow { Rect::from_min_max(pos2(mr.right() + 4.0, f0.top()), pos2(f0.right(), r.top() + w.number.0 - 6.0)) } else { Rect::from_min_max(pos2(mr.right() + 6.0, f0.top()), pos2(f0.right() - right - 6.0, f0.bottom())) };
    let (resp, v) = kit::fader(ui, fr, nid(id, "fader"), level, "Level");
    kit::help(&resp, || format!("{} {} dB. Double-click for 0.", s.name, db_text(level)));
    if let Some(v) = v {
        app.set_volume(id, v);
    }
    learnable(app, ui, fr, target(id, "volume"), &format!("{} level", s.name));

    let col_at = |rr: Row| Rect::from_min_max(pos2(if narrow { f0.left() + meter_w + 4.0 } else { f0.right() - right }, r.top() + rr.0), pos2(f0.right(), r.top() + rr.1));
    if !narrow {
        let pr = col_at(w.pan);
        let kr = Rect::from_center_size(pr.center() - vec2(0.0, 5.0), vec2(28.0, 28.0));
        let (resp, v) = kit::knob(ui, kr, nid(id, "pan"), (s.pan + 1.0) / 2.0, 0.5, true, c.accent, "Balance");
        kit::text(ui.painter(), Rect::from_min_max(pos2(pr.left(), kr.bottom() - 3.0), pr.max), Align2::CENTER_CENTER, &pan_text(s.pan), f(10.0), c.dim);
        kit::help(&resp, || format!("{} sits at {}. Double-click for the centre.", s.name, pan_text(s.pan)));
        if let Some(v) = v {
            app.set_pan(id, v * 2.0 - 1.0);
        }
        learnable(app, ui, kr, target(id, "pan"), &format!("{} balance", s.name));
    }
    let n = match kind {
        Kind::Return => app.ses.return_letter(id).map(String::from).unwrap_or_default(),
        Kind::Main => "On".into(),
        _ => app.ses.order().iter().position(|x| x == id).map(|i| (i + 1).to_string()).unwrap_or_default(),
    };
    let keep = ui.input(|i| i.modifiers.command);
    let on = !s.mute;
    let b = kit::btn(&n).lit(on, if c.dark { mix(c.yellow, c.base, 0.12) } else { c.yellow }).show(ui, col_at(w.number), nid(id, "mute"));
    kit::help(&b, || if on { tip(app, "mute", &format!("{} is on. Click to silence it", s.name)) } else { format!("{} is silent. Click to turn it on", s.name) });
    if b.clicked() {
        app.flip(id, "mute", keep);
    }
    learnable(app, ui, b.rect, target(id, "mute"), &format!("{} on and off", s.name));
    if main {
        // Main has no solo or record, so its loudness sits there.
        if app.saved.show.loudness {
            let lr = Rect::from_min_max(col_at(w.solo).min, col_at(w.arm).max);
            let e = ui.interact(lr, nid(id, "loud"), Sense::hover());
            let mid = lr.center().y;
            kit::text(ui.painter(), Rect::from_min_max(lr.min, pos2(lr.right(), mid + 4.0)), Align2::CENTER_CENTER, &loud_text(lv.loud), fb(if narrow { 11.0 } else { 14.0 }), c.text);
            kit::text(ui.painter(), Rect::from_min_max(pos2(lr.left(), mid + 4.0), lr.max), Align2::CENTER_CENTER, "LUFS", f(10.0), c.dim);
            kit::help(&e, || "How loud the whole mix has sounded over the last three seconds. Streaming sites aim for about -14.".into());
        }
        return;
    }
    let b = kit::btn("S").lit(s.solo, c.blue).show(ui, col_at(w.solo), nid(id, "solo"));
    kit::help(&b, || tip(app, "solo", "Hear only this. Hold Ctrl to add to what is already soloed"));
    if b.clicked() {
        app.flip(id, "solo", keep);
    }
    learnable(app, ui, b.rect, target(id, "solo"), &format!("{} solo", s.name));
    if matches!(kind, Kind::Audio | Kind::Midi) {
        let b = kit::icon(ic::REC, "Record").lit(s.arm, c.red).show(ui, col_at(w.arm), nid(id, "arm"));
        kit::help(&b, || tip(app, "arm", "Record this track"));
        if b.clicked() {
            app.flip(id, "arm", keep);
        }
        learnable(app, ui, b.rect, target(id, "arm"), &format!("{} record", s.name));
    }
    let _ = ink_on;
}

/// Loudness in words short enough for a strip.
fn loud_text(lufs: f32) -> String {
    if lufs <= -69.9 { "-inf".into() } else { format!("{lufs:.1}") }
}

/// Ask before a row that still holds clips goes.
pub fn delete_scene(app: &mut App, n: usize) {
    let used = app.ses.tracks.iter().filter(|t| t.clips.get(n).is_some_and(|c| c.is_some())).count();
    if used == 0 {
        return app.post("/app/clips/scene/remove", json!({"row": n}));
    }
    app.dialog = Some(Dialog::confirm("Delete this row?", format!("It holds {used} clip{}. You can undo this.", if used == 1 { "" } else { "s" }), "Delete", move |a| a.post("/app/clips/scene/remove", json!({"row": n}))));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_audio_interface_output_goes_by_its_own_name() {
        let (a, _) = App::demo();
        let card = &a.devices.asio_device;
        assert_eq!(to_text(&a, Kind::Return, &format!("device:asio:{card} 1/2")), "Monitor");
        assert_eq!(to_text(&a, Kind::Return, &format!("device:asio:{card} 7/8")), format!("7/8 {}", super::card(card)));
        assert_eq!(to_text(&a, Kind::Return, "device:Some Speakers"), "Some Speakers");
    }

    #[test]
    fn the_interface_keeps_its_names_when_the_engine_lists_it_twice() {
        let (mut a, _) = App::demo();
        let driver = a.devices.asio_device.clone();
        let twin = |id: String, flow: &str| crate::model::Device { name: id.clone(), id, flow: flow.into(), ..Default::default() };
        Rc::make_mut(&mut a.devices).devices.push(twin(format!("asio:{driver} 1/2"), "render"));
        Rc::make_mut(&mut a.devices).devices.push(twin(format!("asio:{driver}"), "capture"));
        assert_eq!(to_text(&a, Kind::Return, &format!("device:asio:{driver} 1/2")), "Monitor");
        let s = Strip { from: Some(Source::Device { device: format!("asio:{driver}") }), ..Default::default() };
        assert_eq!(from_text(&a, &s), "USB Audio");
        assert_eq!((card("VB-Matrix VASIO-32"), card("ASIO")), ("VB-Matrix".into(), "Audio interface".into()));
        assert!(windows(&a, "render").chain(windows(&a, "capture")).all(|d| !d.id.starts_with("asio:")));
    }

    #[test]
    fn a_strips_own_device_is_named_in_words() {
        let (a, _) = App::demo();
        let s = Strip { from: Some(Source::Device { device: "etcher:t9:from".into() }), ..Default::default() };
        assert_eq!(from_text(&a, &s), "Own device");
        assert_eq!(to_text(&a, Kind::Return, "device:etcher:r9:to"), "Own device");
    }

    #[test]
    fn every_strip_on_screen_is_whole() {
        for (w, h) in [(760.0, 520.0), (760.0, 1000.0), (1440.0, 900.0), (2560.0, 1400.0)] {
            let (app, _) = App::demo();
            let mut s = crate::gpu::Stage::new(app, w, h);
            s.settle();
            let ses = s.app.ses.clone();
            for list in [&ses.tracks, &ses.returns] {
                let seen: Vec<_> = list.iter().filter_map(|t| s.ctx.read_response(nid("strip", &t.id))).collect();
                assert!(!seen.is_empty(), "no strips at {w}");
                for r in seen {
                    assert!(r.interact_rect.width() >= r.rect.width() - 0.5, "a strip is cut at {w}: {:?} shows {:?}", r.rect, r.interact_rect);
                }
            }
        }
    }

    #[test]
    fn a_return_keeps_a_row_for_the_send_it_cannot_have() {
        let (app, _) = App::demo();
        let mut s = crate::gpu::Stage::new(app, 2560.0, 1400.0);
        s.settle();
        let ses = s.app.ses.clone();
        let (a, b) = (&ses.returns[0].id, &ses.returns[1].id);
        let row = |from: &str, to: &str| s.ctx.read_response(nid(from, &format!("send:{to}"))).expect("a send row").rect;
        assert_eq!(row(a, a).top(), row(b, a).top());
        assert_eq!(row(a, a).height(), row(b, a).height());
    }

    #[test]
    fn whole_numbers_drop_their_point() {
        assert_eq!((whole(-6.0), whole(-0.01), whole(2.5)), ("-6".into(), "0".into(), "2.5".into()));
    }
}
