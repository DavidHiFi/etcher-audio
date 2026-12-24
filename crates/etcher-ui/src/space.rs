//! The recording a Hybrid Reverb takes its room from: its row, its menu, and files dropped on it.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use eframe::egui::{Rect, Ui};
use serde_json::{json, Value};

use crate::app::{nid, App, At, Carry, FILES};
use crate::kit;
use crate::model::Step;
use crate::overlay::{item, line, Item, Menu};
use crate::theme::ic;

pub const KIND: &str = "hybrid-reverb";
pub const SOUNDS: [&str; 9] = ["wav", "mp3", "flac", "ogg", "oga", "m4a", "aac", "aif", "aiff"];

/// A file window that is open, and the reverb it was opened for.
pub struct Picking {
    at: At,
    step: String,
    answer: Receiver<Option<PathBuf>>,
}

pub fn of(s: &Step) -> &str {
    s.extra.get("path").and_then(Value::as_str).unwrap_or("")
}

fn stem(file: &str) -> &str {
    let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
    name.rsplit_once('.').map_or(name, |x| x.0)
}

fn reverb<'a>(app: &'a App, at: &At) -> Option<&'a Step> {
    app.fx.chain(&at.0).and_then(|c| c.at(&at.1)).filter(|s| s.kind == KIND)
}

/// Gives a reverb a recording, or its built-in room when `file` is empty.
pub fn set(a: &mut App, at: &At, file: &str) {
    if reverb(a, at).is_none() {
        return;
    }
    let path = at.1.clone();
    a.edit_chain(&at.0, |c| {
        let Some(s) = c.at_mut(&path) else { return false };
        if file.is_empty() { s.extra.remove("path") } else { s.extra.insert("path".into(), json!(file)) };
        true
    });
}

pub fn menu(app: &App, at: &At, now: &str) -> Vec<Item> {
    let own = at.clone();
    let mut v = vec![item("Built-in room", move |a| set(a, &own, "")).tick(now.is_empty()), line()];
    let d = app.doc(FILES);
    let dir = d["dir"].as_str().unwrap_or("").trim_end_matches(['/', '\\']).to_string();
    let mut listed = false;
    for name in d["files"].as_array().into_iter().flatten().filter_map(|x| x["name"].as_str()).filter(|_| !dir.is_empty()) {
        let (at, full) = (at.clone(), format!("{dir}/{name}"));
        let on = full.replace('\\', "/") == now.replace('\\', "/");
        listed |= on;
        v.push(item(stem(name), move |a| set(a, &at, &full)).icon(ic::WAVE).tick(on));
    }
    if !now.is_empty() && !listed {
        v.push(item(stem(now), |_| {}).icon(ic::WAVE).tick(true));
    }
    if !matches!(v.len(), 2) {
        v.push(line());
    }
    let at = at.clone();
    v.push(item("Choose a recording\u{2026}", move |a| a.pick_for = Some(at.clone())).icon(ic::FOLDER).when(app.picking.is_none()));
    v
}

pub fn row(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step) {
    app.need(FILES);
    let now = of(s);
    let gone = !now.is_empty() && ui.data_mut(|d| *d.get_temp_mut_or_insert_with(nid("gone", now), || !Path::new(now).exists()));
    let shown = if gone { format!("{} (file not found)", stem(now)) } else { stem(now).to_string() };
    let b = kit::drop(ui, r, nid("space", &App::fold_key(at)), &shown, "Built-in room", "Recording of a room");
    kit::help(&b, || {
        if gone {
            format!("{now} isn't there any more, so the built-in room plays instead.")
        } else {
            "Take the room from a recording. You can also drop a sound on this device.".into()
        }
    });
    if b.clicked() {
        app.menu = Some(Menu::under(r, menu(app, at, now)));
    }
}

/// Lets a sound carried from the browser land on the reverb.
pub fn target(app: &mut App, ui: &Ui, r: Rect, at: &At) {
    let Some(Carry::Sound(file)) = app.carry.clone() else { return };
    if crate::session::target_edge(ui, r, kit::r_row()) {
        let at = at.clone();
        app.drop = Some(std::rc::Rc::new(move |a| set(a, &at, &file)));
    }
}

/// Takes a sound file dropped on the window when a reverb is the chosen device.
pub fn dropped(app: &mut App, file: &str) -> bool {
    let Some(at) = app.step.clone() else { return false };
    let Some(was) = reverb(app, &at).map(|s| of(s).to_string()) else { return false };
    set(app, &at, file);
    app.toast_with(&format!("The reverb now uses {}", stem(file)), "Undo", move |a| set(a, &at, &was));
    true
}

/// Opens the file window off the drawing thread, and hands its answer to the reverb.
pub fn poll(app: &mut App, ui: &Ui) {
    if let Some(at) = app.pick_for.take() {
        let step = reverb(app, &at).map(|s| s.id.clone());
        if let (Some(step), None) = (step, &app.picking) {
            let (tx, answer) = channel();
            let ctx = ui.ctx().clone();
            let open = move || {
                let file = rfd::FileDialog::new().set_title("Choose a recording of a room").add_filter("Sounds", &SOUNDS).pick_file();
                let _ = tx.send(file);
                ctx.request_repaint();
            };
            match std::thread::Builder::new().name("etcher-file-window".into()).spawn(open) {
                Ok(_) => app.picking = Some(Picking { at, step, answer }),
                Err(e) => app.toast(&format!("The file window could not open: {e}"), true),
            }
        }
    }
    let got = match app.picking.as_ref().map(|p| p.answer.try_recv()) {
        None | Some(Err(TryRecvError::Empty)) => return,
        Some(Ok(f)) => f,
        Some(Err(TryRecvError::Disconnected)) => None,
    };
    let Some(p) = app.picking.take() else { return };
    let Some(file) = got else { return };
    // The rack may have changed while the file window was open.
    if reverb(app, &p.at).is_some_and(|s| s.id == p.step) {
        set(app, &p.at, &file.to_string_lossy());
    } else {
        app.toast("That reverb moved while you were choosing. Try again.", true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_reverb() -> (App, At) {
        let (mut a, _f) = App::demo();
        a.add_step("obs", Step { kind: KIND.into(), on: true, ..Default::default() }, None);
        a.replies();
        let at = a.fx.chains.iter().find_map(|c| c.effects.iter().position(|s| s.kind == KIND).map(|i| (c.name.clone(), vec![i]))).unwrap();
        (a, at)
    }

    #[test]
    fn a_reverb_takes_a_recording_and_gives_it_back() {
        let (mut a, at) = with_reverb();
        set(&mut a, &at, "C:/Rooms/Hall.wav");
        assert_eq!(of(reverb(&a, &at).unwrap()), "C:/Rooms/Hall.wav");
        set(&mut a, &at, "");
        assert!(!reverb(&a, &at).unwrap().extra.contains_key("path"));
    }

    #[test]
    fn a_dropped_sound_goes_to_the_chosen_reverb_only() {
        let (mut a, at) = with_reverb();
        a.step = Some(at.clone());
        a.dropped_file(Path::new("C:/Rooms/Hall.wav"));
        assert_eq!(of(reverb(&a, &at).unwrap()), "C:/Rooms/Hall.wav");
        assert!(a.toasts.last().unwrap().action.is_some(), "it can be undone");
        a.step = None;
        a.dropped_file(Path::new("C:/Rooms/Other.wav"));
        assert_eq!(of(reverb(&a, &at).unwrap()), "C:/Rooms/Hall.wav");
    }
}
