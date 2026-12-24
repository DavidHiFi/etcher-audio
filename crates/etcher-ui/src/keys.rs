//! Every command, its keys, and the keyboard handling.

use crate::app::{App, SETS};
use crate::model::MAIN;
use crate::overlay::{Dialog, Menu};
use crate::theme::ic;
use eframe::egui::{self, Context, Event, Key, Modifiers, PointerButton};
use serde_json::json;

pub struct Cmd {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub group: &'static str,
    pub keys: &'static [&'static str],
    pub run: fn(&mut App),
}

const fn cmd(id: &'static str, group: &'static str, label: &'static str, icon: &'static str, keys: &'static [&'static str], run: fn(&mut App)) -> Cmd {
    Cmd { id, label, icon, group, keys, run }
}

fn each(app: &mut App, what: &str) {
    for id in app.sel.clone() {
        app.flip(&id, what, true);
    }
}
fn view(app: &mut App, v: &str) {
    app.saved.view = v.into();
}

pub const CMDS: &[Cmd] = &[
    cmd("commands", "Window", "Find a command", ic::SEARCH, &["Ctrl+K"], |a| a.dialog = Some(Dialog::commands())),
    cmd("play", "Transport", "Play or pause the arrangement", ic::PLAY, &["Space"], |a| a.post("/app/arr/transport", json!({"do": "toggle"}))),
    cmd("back", "Transport", "Go to the start", ic::LEFT, &["Home"], |a| a.post("/app/arr/transport", json!({"do": "back"}))),
    cmd("record", "Transport", "Record armed tracks", ic::REC, &["F9"], record),
    cmd("stop_clips", "Transport", "Stop all clips", ic::STOP, &["Ctrl+."], |a| a.post("/app/clips/stop", json!({}))),
    cmd("tap", "Transport", "Tap the tempo", ic::DOT, &["T"], tap),
    cmd("engine", "Transport", "Turn the sound engine on or off", ic::POWER, &["Ctrl+Shift+E"], engine),
    cmd("session", "View", "Show the mixer", ic::BARS, &["F1"], |a| view(a, "session")),
    cmd("arrange", "View", "Show the arrangement", ic::WAVE, &["F2"], |a| view(a, "arrange")),
    cmd("clips", "View", "Show recordings and clips", ic::MUSIC, &["F3"], |a| view(a, "clips")),
    cmd("patch", "View", "Show the patch bay", ic::GRID, &["F4"], |a| view(a, "patch")),
    cmd("swap", "View", "Swap mixer and arrangement", ic::REFRESH, &["Tab"], |a| {
        let v = if a.saved.view == "session" { "arrange" } else { "session" };
        view(a, v)
    }),
    cmd("browser", "View", "Show or hide the browser", ic::BROWSER, &["Ctrl+Alt+B"], |a| a.saved.browser ^= true),
    cmd("devices", "View", "Show or hide the device panel", ic::DEVICE, &["Ctrl+Alt+D"], |a| a.saved.devices ^= true),
    cmd("clip", "View", "Show or hide the clip panel", ic::EDIT, &["Ctrl+Alt+C"], |a| a.saved.clip ^= true),
    cmd("new_audio", "Tracks", "Add an audio track", ic::PLUS, &["Ctrl+T"], |a| a.add_strip("track")),
    cmd("new_midi", "Tracks", "Add a MIDI track", ic::PIANO, &["Ctrl+Shift+T"], |a| a.add_strip("midi")),
    cmd("new_return", "Tracks", "Add a return track", ic::LOOP, &["Ctrl+Alt+T"], |a| a.add_strip("return")),
    cmd("new_scene", "Tracks", "Add a scene", ic::PLUS, &["Ctrl+I"], |a| {
        let row = a.scene.map_or(a.ses.scene_count(), |s| s + 1);
        a.post("/app/clips/scene/insert", json!({"row": row}))
    }),
    cmd("all", "Tracks", "Choose every track", ic::CHECK, &["Ctrl+A"], |a| {
        a.scene = None;
        a.step = None;
        a.sel = a.ses.tracks.iter().map(|t| t.id.clone()).collect();
    }),
    cmd("group", "Tracks", "Group the chosen tracks", ic::FOLDER, &["Ctrl+G"], group),
    cmd("duplicate", "Tracks", "Duplicate", ic::PLUS, &["Ctrl+D"], |a| {
        for id in a.sel.clone() {
            a.post("/app/session/duplicate", json!({"strip": id}))
        }
    }),
    cmd("rename", "Tracks", "Rename", ic::EDIT, &["Ctrl+R", "F6"], rename),
    cmd("delete", "Tracks", "Delete", ic::TRASH, &["Delete"], delete),
    cmd("mute", "Tracks", "Mute the chosen tracks", ic::MUTE, &["M"], |a| each(a, "mute")),
    cmd("solo", "Tracks", "Solo the chosen tracks", ic::HEADPHONES, &["S"], |a| each(a, "solo")),
    cmd("arm", "Tracks", "Arm the chosen tracks", ic::REC, &["C"], |a| each(a, "arm")),
    cmd("left", "Tracks", "Choose the strip to the left", ic::LEFT, &["Left"], |a| step(a, -1)),
    cmd("right", "Tracks", "Choose the strip to the right", ic::RIGHT, &["Right"], |a| step(a, 1)),
    cmd("move_left", "Tracks", "Move the track left", ic::LEFT, &["Ctrl+Left"], |a| shift(a, -1)),
    cmd("move_right", "Tracks", "Move the track right", ic::RIGHT, &["Ctrl+Right"], |a| shift(a, 1)),
    cmd("louder", "Tracks", "Turn the track up 1 dB", ic::SPEAKER, &["Up"], |a| nudge(a, 1.0)),
    cmd("quieter", "Tracks", "Turn the track down 1 dB", ic::SPEAKER, &["Down"], |a| nudge(a, -1.0)),
    cmd("panic", "Tracks", "Mute everything", ic::MUTE, &["Ctrl+Shift+M"], |a| {
        let on = !a.fx.muted;
        a.post("/app/fx/mute", json!({"on": on}));
        a.toast(if on { "Everything is muted" } else { "Sound is back on" }, false)
    }),
    cmd("undo", "Set", "Undo", ic::UNDO, &["Ctrl+Z"], |a| undo(a, true)),
    cmd("redo", "Set", "Redo", ic::REDO, &["Ctrl+Y", "Ctrl+Shift+Z"], |a| undo(a, false)),
    cmd("history", "Set", "Undo history", ic::UNDO, &["Ctrl+Alt+Z"], |a| a.dialog = Some(Dialog::History)),
    cmd("save", "Set", "Save the set", ic::SAVE, &["Ctrl+S"], |a| {
        if a.doc(SETS)["current"]["path"].as_str().is_none_or(str::is_empty) {
            save_as(a)
        } else {
            a.post_then("/app/sets/save", json!({}), |a, _| a.toast("Set saved", false))
        }
    }),
    cmd("save_as", "Set", "Save the set as", ic::SAVE, &["Ctrl+Shift+S"], save_as),
    cmd("new", "Set", "Start a new set", ic::PLUS, &["Ctrl+N"], |a| leave(a, "Start a new set?", "New set", |a| a.post("/app/sets/new", json!({})))),
    cmd("midi", "MIDI", "Give keys and knobs to controls", ic::PIANO, &["Ctrl+M"], |a| a.midi_mode ^= true),
    cmd("midi_list", "MIDI", "Show all MIDI controls", ic::PIANO, &[], |a| a.dialog = Some(Dialog::Midi)),
    cmd("apps", "Window", "Programs making sound", ic::APP, &["Ctrl+Alt+P"], |a| a.dialog = Some(Dialog::Apps { find: String::new() })),
    cmd("health", "Window", "Health check", ic::CHECK, &[], |a| a.dialog = Some(Dialog::Health)),
    cmd("log", "Window", "Open the record", ic::INFO, &[], |a| a.dialog = Some(Dialog::Log { find: String::new(), bad: false })),
    cmd("rescan", "Window", "Look for new plug-ins", ic::REFRESH, &[], |a| a.post("/app/plugins/rescan", json!({}))),
    cmd("settings", "Window", "Settings", ic::COG, &["Ctrl+,"], |a| a.dialog = Some(Dialog::settings("sound"))),
    cmd("keys", "Window", "Keyboard shortcuts", ic::INFO, &["Ctrl+/"], |a| a.dialog = Some(Dialog::settings("keys"))),
    cmd("bigger", "Window", "Make everything bigger", ic::PLUS, &["Ctrl+=", "Ctrl++"], |a| zoom(a, 0.1)),
    cmd("smaller", "Window", "Make everything smaller", ic::DOWN, &["Ctrl+-"], |a| zoom(a, -0.1)),
    cmd("usual", "Window", "Usual size", ic::REFRESH, &["Ctrl+0"], |a| a.saved.zoom = 1.0),
];

pub fn zoom(a: &mut App, by: f32) {
    a.saved.zoom = (((a.saved.zoom + by) * 10.0).round() / 10.0).clamp(0.7, 2.0);
}

pub fn record(a: &mut App) {
    if !a.recording && !a.ses.tracks.iter().any(|t| t.arm) {
        return a.toast("Arm a track first, with the round button at the bottom of its strip", true);
    }
    let on = !a.recording;
    a.post("/app/record", json!({"on": on}));
}

pub fn engine(a: &mut App) {
    if a.offline {
        return a.start_engine();
    }
    let path = if a.running { "/app/routing/stop" } else { "/app/routing/start" };
    a.post(path, json!({}));
}

/// Averages the last few taps. A gap over two seconds starts again.
pub fn tap(a: &mut App) {
    if a.taps.last().is_some_and(|l| a.t - l > 2.0) {
        a.taps.clear();
    }
    a.taps.push(a.t);
    if a.taps.len() > 6 {
        a.taps.remove(0);
    }
    if a.taps.len() > 2 {
        let beat = (a.taps[a.taps.len() - 1] - a.taps[0]) / (a.taps.len() - 1) as f64;
        if beat > 0.0 {
            a.change("tempo_bpm", json!(((60.0 / beat) * 10.0).round() / 10.0));
        }
    }
}

fn undo(a: &mut App, back: bool) {
    a.post_then(if back { "/app/undo" } else { "/app/redo" }, json!({}), |a, v| {
        if let Some(m) = v["message"].as_str() {
            a.toast(m, false)
        }
    });
}

pub fn save_as(a: &mut App) {
    let d = a.doc(SETS);
    let name = d["current"]["name"].as_str().unwrap_or("My set").to_string();
    let dir = d["dir"].as_str().unwrap_or("").to_string();
    a.dialog = Some(Dialog::ask("Save the set as", "", &name, "Save", move |a, n| {
        let clean: String = n.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) { '-' } else { c }).collect();
        a.post_then("/app/sets/save_as", json!({"path": format!("{dir}\\{clean}.etcher")}), move |a, _| a.toast(&format!("Saved as {clean}"), false));
    }));
}

/// Runs `then`, asking first when the open set has unsaved changes.
pub fn leave(a: &mut App, title: &str, label: &str, then: impl Fn(&mut App) + 'static) {
    if a.doc(SETS)["current"]["dirty"].as_bool() == Some(true) {
        a.dialog = Some(Dialog::confirm(title, "The set that is open has changes that are not saved. They will be lost.", label, then));
    } else {
        then(a);
    }
}

fn group(a: &mut App) {
    let ids: Vec<String> = a.sel.iter().filter(|s| a.ses.tracks.iter().any(|t| &t.id == *s)).cloned().collect();
    if ids.len() < 2 {
        return a.toast("Choose two or more tracks to group", true);
    }
    a.post("/app/session/group", json!({"strips": ids}));
}

pub fn rename(a: &mut App) {
    if let Some((t, n)) = a.slot.clone() {
        if let Some(c) = a.ses.strip(&t).and_then(|s| s.clips.get(n)).and_then(|c| c.as_ref()).map(|c| c.name.clone()) {
            return a.start_rename(format!("clip:{t}:{n}"), &c);
        }
    }
    if let Some(n) = a.scene {
        let was = a.ses.scenes.get(n).map(|s| s.name.clone()).unwrap_or_default();
        return a.start_rename(format!("scene:{n}"), &was);
    }
    if let Some(id) = a.main_sel().map(String::from) {
        if id != MAIN {
            let was = a.ses.name_of(&id).to_string();
            a.start_rename(format!("strip:{id}"), &was);
        }
    }
}

pub fn delete(a: &mut App) {
    if let Some(at) = a.step.clone() {
        return crate::devices::remove(a, &at);
    }
    if let Some((t, id)) = a.arr.clone() {
        let left: Vec<_> = a.ses.strip(&t).map(|s| s.arr.iter().filter(|c| c.id != id).cloned().collect()).unwrap_or_default();
        a.arr = None;
        a.set_lane(&t, left);
        return a.toast_with("Clip deleted", "Undo", |a| undo(a, true));
    }
    if let Some((t, n)) = a.slot.clone() {
        if a.ses.strip(&t).and_then(|s| s.clips.get(n)).is_some_and(|c| c.is_some()) {
            a.post("/app/clips/remove", json!({"track": t, "slot": n}));
            return a.toast_with("Clip deleted", "Undo", |a| undo(a, true));
        }
        return;
    }
    if let Some(n) = a.scene {
        a.post("/app/clips/scene/remove", json!({"row": n}));
        a.scene = None;
        return a.toast_with("Scene deleted", "Undo", |a| undo(a, true));
    }
    let ids: Vec<String> = a.sel.iter().filter(|s| *s != MAIN).cloned().collect();
    if !ids.is_empty() {
        a.delete_strips(ids);
    }
}

fn step(a: &mut App, by: i32) {
    let order = a.ses.order();
    let now = a.main_sel().and_then(|s| order.iter().position(|o| o == s)).map_or(0, |i| i as i32 + by);
    if let Some(id) = order.get(now.clamp(0, order.len().max(1) as i32 - 1) as usize) {
        (a.step, a.slot, a.arr) = (None, None, None);
        a.pick(&id.clone(), false, false);
    }
}
fn shift(a: &mut App, by: i32) {
    if let Some(id) = a.main_sel().map(String::from) {
        a.move_strip(&id, by);
    }
}
fn nudge(a: &mut App, by: f32) {
    if let Some((id, v)) = a.main_sel().and_then(|s| a.ses.strip(s)).map(|s| (s.id.clone(), crate::model::db(s.volume))) {
        a.set_volume(&id, (v + by).clamp(-60.0, 6.0));
    }
}

/// How a key press is written, as in "Ctrl+Shift+S".
pub fn chord(m: Modifiers, k: Key) -> String {
    let mut s = String::new();
    for (on, n) in [(m.ctrl || m.command, "Ctrl+"), (m.alt, "Alt+"), (m.shift, "Shift+")] {
        if on {
            s += n;
        }
    }
    s + match k {
        Key::ArrowLeft => "Left",
        Key::ArrowRight => "Right",
        Key::ArrowUp => "Up",
        Key::ArrowDown => "Down",
        Key::Comma => ",",
        Key::Period => ".",
        Key::Slash => "/",
        Key::Equals => "=",
        Key::Plus => "+",
        Key::Minus => "-",
        k => k.name(),
    }
}

fn order(s: &str) -> Vec<String> {
    let mut v: Vec<String> = s.replace("++", "+plus").split('+').map(|x| x.to_lowercase()).collect();
    v.sort();
    v
}

pub fn keys_of(a: &App, id: &str) -> Vec<String> {
    a.saved.keys.get(id).cloned().unwrap_or_else(|| CMDS.iter().find(|c| c.id == id).map_or(vec![], |c| c.keys.iter().map(|k| k.to_string()).collect()))
}
/// The first shortcut of a command, for menus and help.
pub fn shown(a: &App, id: &str) -> String {
    keys_of(a, id).into_iter().next().unwrap_or_default()
}
pub fn owner(a: &App, keys: &str) -> Option<&'static Cmd> {
    let want = order(keys);
    CMDS.iter().find(|c| keys_of(a, c.id).iter().any(|k| order(k) == want))
}

/// The label with its shortcut, for help.
pub fn tip(a: &App, id: &str, label: &str) -> String {
    let k = shown(a, id);
    if k.is_empty() { label.into() } else { format!("{label}  ({k})") }
}

pub fn handle(app: &mut App, ctx: &Context) {
    if app.menu.is_some() || app.dialog.is_some() || app.rename.is_some() {
        return;
    }
    let typing = ctx.text_edit_focused();
    // A focused knob or splitter uses the plain arrows, Home and Enter itself.
    let held = ctx.memory(|m| m.focused().is_some());
    let events = ctx.input(|i| i.events.clone());
    for e in events {
        match e {
            Event::Key { key, pressed: true, repeat, modifiers, .. } => {
                if key == Key::Escape && !typing {
                    escape(app, ctx);
                    continue;
                }
                let plain = !(modifiers.ctrl || modifiers.command || modifiers.alt);
                let own = matches!(key, Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown | Key::Home | Key::Space | Key::Tab | Key::Delete);
                let edits = typing && (plain && !key.name().starts_with('F') || matches!(key, Key::A | Key::C | Key::V | Key::X | Key::Z | Key::Y | Key::ArrowLeft | Key::ArrowRight));
                if edits || (held && plain && own) {
                    continue;
                }
                let Some(c) = owner(app, &chord(modifiers, key)) else { continue };
                if repeat && !matches!(c.id, "left" | "right" | "louder" | "quieter" | "undo" | "redo" | "bigger" | "smaller") {
                    continue;
                }
                (c.run)(app);
                if key == Key::Tab {
                    ctx.memory_mut(|m| m.stop_text_input());
                }
                ctx.request_repaint();
            }
            Event::PointerButton { button: PointerButton::Extra1, pressed: true, .. } => undo(app, true),
            Event::PointerButton { button: PointerButton::Extra2, pressed: true, .. } => undo(app, false),
            Event::Copy if !typing => app.toast("Use Duplicate (Ctrl+D) to copy tracks, or drag a clip with Ctrl held", false),
            _ => {}
        }
    }
}

/// Lets go of one thing at a time, the newest first.
fn escape(app: &mut App, ctx: &Context) {
    if app.learn.take().is_some() || app.carry.take().is_some() {
    } else if app.midi_mode {
        app.midi_mode = false;
    } else if let Some(id) = ctx.memory(|m| m.focused()) {
        ctx.memory_mut(|m| m.surrender_focus(id));
    } else {
        (app.step, app.slot, app.arr, app.scene) = (None, None, None, None);
    }
}

/// A command as a menu row, with its shortcut.
pub fn entry(app: &App, id: &str) -> crate::overlay::Item {
    let c = CMDS.iter().find(|c| c.id == id).expect("a command that exists");
    crate::overlay::item(c.label, c.run).icon(c.icon).hint(shown(app, id))
}

pub fn open(app: &mut App, at: egui::Rect, items: Vec<crate::overlay::Item>) {
    app.menu = Some(Menu::under(at, items));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_commands_share_a_key_and_ids_are_unique() {
        let mut keys = std::collections::HashMap::new();
        let mut ids = std::collections::HashSet::new();
        for c in CMDS {
            assert!(ids.insert(c.id), "{} twice", c.id);
            for k in c.keys {
                if let Some(o) = keys.insert(order(k), c.id) {
                    panic!("{k} runs both {o} and {}", c.id);
                }
            }
        }
    }

    #[test]
    fn every_track_can_be_chosen_and_grouped_at_once() {
        let (mut a, _) = App::demo();
        let run = |a: &mut App, id: &str| (CMDS.iter().find(|c| c.id == id).unwrap().run)(a);
        let had = a.ses.groups.len();
        a.sel = vec![a.ses.tracks[0].id.clone()];
        run(&mut a, "group");
        assert!(a.toasts.iter().any(|t| t.bad), "one track is not a group");
        a.toasts.clear();
        run(&mut a, "all");
        assert_eq!(a.sel.len(), a.ses.tracks.len());
        run(&mut a, "group");
        a.replies();
        assert!(a.toasts.iter().all(|t| !t.bad));
        assert!(a.ses.tracks.iter().all(|t| t.group.is_some() && t.group == a.ses.tracks[0].group), "had {had} groups");
    }

    #[test]
    fn a_press_is_written_the_way_the_list_writes_it() {
        let (a, _) = App::demo();
        let m = Modifiers { ctrl: true, command: true, shift: true, ..Default::default() };
        assert_eq!(owner(&a, &chord(m, Key::S)).unwrap().id, "save_as");
        assert_eq!(owner(&a, &chord(Modifiers::CTRL, Key::Comma)).unwrap().id, "settings");
        assert_eq!(owner(&a, &chord(Modifiers::CTRL, Key::Plus)).unwrap().id, "bigger");
        assert_eq!(owner(&a, &chord(Modifiers::NONE, Key::Space)).unwrap().id, "play");
    }
}
