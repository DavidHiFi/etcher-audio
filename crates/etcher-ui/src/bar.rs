//! The top bar: the set, the views, the transport and the engine.

use crate::app::{nid, App, SETS};
use crate::keys::{self, entry, tip};
use crate::kit;
use crate::overlay::{head, item, line, more, Dialog, Item, Menu};
use crate::theme::{f, fb, ic, pal};
use eframe::egui::{pos2, vec2, Align2, Rect, Ui};
use serde_json::json;

const H: f32 = 30.0;

pub fn set_menu(app: &App) -> Vec<Item> {
    let d = app.doc(SETS);
    let recent: Vec<Item> = d["recent"].as_array().into_iter().flatten().filter_map(|r| {
        let (n, p) = (r["name"].as_str()?.to_string(), r["path"].as_str()?.to_string());
        let (name, path) = (n.clone(), p);
        Some(item(&n, move |a| {
            let (name, path) = (name.clone(), path.clone());
            keys::leave(a, &format!("Open {name}?"), "Open", move |a| a.post("/app/sets/open", json!({"path": path})))
        }).icon(ic::OPEN))
    }).collect();
    vec![
        entry(app, "new"),
        more("Open a recent set", recent).icon(ic::OPEN),
        line(),
        entry(app, "save"),
        entry(app, "save_as"),
        item("Go back to the saved version", |a| a.dialog = Some(Dialog::confirm("Go back to the saved version?", "Everything changed since the last save is put back. You can undo this.", "Go back", |a| a.post("/app/sets/revert", json!({})))))
            .icon(ic::REFRESH)
            .when(d["current"]["dirty"].as_bool() == Some(true)),
        line(),
        item("Start new sets like this one", |a| a.post_then("/app/sets/save_default", json!({}), |a, _| a.toast("New sets now start like this one", false))).icon(ic::CHECK),
        item("Start new sets empty", |a| a.post("/app/sets/default/clear", json!({}))).icon(ic::CLOSE).when(d["default_exists"].as_bool() == Some(true)),
        line(),
        item("Open the sets folder", |a| a.post("/app/open", json!({"what": "session"}))).icon(ic::FOLDER),
        entry(app, "history"),
    ]
}

fn add_menu(app: &App) -> Vec<Item> {
    vec![entry(app, "new_audio"), entry(app, "new_midi"), entry(app, "new_return"), entry(app, "group"), line(), entry(app, "new_scene")]
}

fn more_menu(app: &App, tight: u8) -> Vec<Item> {
    // What a narrow window has no room for is still one click away.
    let mut v = vec![];
    if tight >= 5 {
        v.push(entry(app, "undo"));
    }
    if tight >= 4 {
        v.push(entry(app, "redo"));
    }
    if tight >= 6 {
        v.push(item("Loop the marked part", flip_loop).icon(ic::LOOP).tick(app.ses.arr_loop.on));
    }
    if tight >= 2 {
        v.extend([entry(app, "tap"), line()]);
    }
    v.extend([
        entry(app, "commands"), line(), head("Panels"),
        entry(app, "browser").tick(app.saved.browser), entry(app, "devices").tick(app.saved.devices), entry(app, "clip").tick(app.saved.clip),
        line(), entry(app, "midi").tick(app.midi_mode), entry(app, "midi_list"), entry(app, "apps"), entry(app, "health"), entry(app, "log"), entry(app, "keys"),
    ]);
    v
}

fn flip_loop(app: &mut App) {
    let l = &app.ses.arr_loop;
    let v = json!({"on": !l.on, "start": l.start, "len": if l.len > 0.0 { l.len } else { 16.0 }});
    app.post("/app/arr/loop", v);
}

pub fn show(app: &mut App, ui: &mut Ui, r: Rect) {
    let c = pal();
    let y = r.center().y - H / 2.0;
    let views: [(&str, &str, &str, &str); 4] = [("session", "Session", ic::BARS, "The mixer and its clips"), ("arrange", "Arrange", ic::WAVE, "Clips along a timeline"), ("clips", "Clips", ic::MUSIC, "Recordings and editing"), ("patch", "Patch bay", ic::GRID, "Every input to every output")];
    let full: f32 = views.iter().map(|v| kit::btn(v.1).wants(ui.painter()) + 4.0).sum();
    let mut x = r.left() + 8.0;
    let at = |x: f32, w: f32| Rect::from_min_size(pos2(x, y), vec2(w, H));

    // Left: browser, the set, undo.
    let b = kit::icon(ic::BROWSER, "Browser").lit(app.saved.browser, c.accent).show(ui, at(x, 34.0), nid("bar", "browser"));
    kit::help(&b, || tip(app, "browser", "Show or hide the browser"));
    if b.clicked() {
        app.saved.browser ^= true;
    }
    x += 40.0;
    let d = app.doc(SETS);
    let name = d["current"]["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("Untitled set").to_string();
    let shown = if d["current"]["dirty"].as_bool() == Some(true) { format!("{name} *") } else { name.clone() };
    let w = (kit::width(ui.painter(), &shown, f(13.0)) + 44.0).clamp(110.0, 220.0);
    let on_w = kit::btn("Off").icon(ic::POWER).wants(ui.painter());
    // Each step gives up a little more, in the order it is missed least.
    let ends = |t: u8| {
        let undo = if t >= 5 { 0.0 } else if t >= 4 { 40.0 } else { 80.0 };
        let left = 8.0 + 40.0 + w + 6.0 + undo + 6.0;
        let right = 8.0 + 3.0 * 40.0 + if t >= 4 { 40.0 } else { 40.0 + on_w + 6.0 };
        let trans = if t >= 6 { 3.0 } else { 4.0 } * 40.0 + 70.0 + if t >= 3 { 0.0 } else { 76.0 } + if t >= 2 { 0.0 } else { 52.0 };
        (left, right, if t >= 1 { 4.0 * 38.0 } else { full } + 12.0 + trans)
    };
    let over = |t: u8| { let (a, b, m) = ends(t); a + b + m + 12.0 - r.width() };
    // The set's name keeps its room for as long as anything else can go in the More menu.
    let tight = (0..6).find(|t| over(*t) <= 0.0).unwrap_or(6);
    let mid = ends(tight).2;
    let w = (w - over(tight).max(0.0)).max(110.0);
    let b = kit::drop(ui, at(x, w), nid("bar", "set"), &shown, "Untitled set", "Set");
    kit::help(&b, || if shown.ends_with('*') { format!("{name}. It has changes that are not saved.") } else { name.clone() });
    if b.clicked() {
        let v = set_menu(app);
        app.menu = Some(Menu::under(b.rect, v));
    }
    x += w + 6.0;
    let h = app.doc(crate::app::HISTORY);
    for (id, g, n, word) in [("undo", ic::UNDO, "back_count", "back"), ("redo", ic::REDO, "ahead_count", "ahead")] {
        if tight >= 5 || (tight >= 4 && id == "redo") {
            continue;
        }
        let on = h[n].as_u64().unwrap_or(1) > 0;
        let b = kit::icon(g, id).enabled(on).show(ui, at(x, 34.0), nid("bar", id));
        kit::help(&b, || {
            let what = h[word][0].as_str().unwrap_or("");
            let label = if id == "undo" { "Undo" } else { "Redo" };
            tip(app, id, &if what.is_empty() { label.to_string() } else { format!("{label}: {what}") })
        });
        if b.clicked() {
            (keys::CMDS.iter().find(|k| k.id == id).unwrap().run)(app);
        }
        if b.secondary_clicked() {
            app.dialog = Some(Dialog::History);
        }
        x += 40.0;
    }
    let left = x + 6.0;

    // Right: engine, load, MIDI, settings.
    let mut x = r.right() - 8.0;
    let mut right = |w: f32| {
        x -= w;
        let q = at(x, w);
        x -= 6.0;
        q
    };
    let q = right(34.0);
    let b = kit::icon(ic::COG, "Settings").show(ui, q, nid("bar", "settings"));
    kit::help(&b, || tip(app, "settings", "Settings"));
    if b.clicked() {
        app.dialog = Some(Dialog::settings("sound"));
    }
    let b = kit::icon(ic::MORE, "More").show(ui, right(34.0), nid("bar", "more"));
    kit::help(&b, || "Panels, tools and shortcuts".into());
    if b.clicked() {
        let v = more_menu(app, tight);
        app.menu = Some(Menu::under(b.rect, v));
    }
    if tight < 4 {
        let b = kit::icon(ic::PIANO, "MIDI map").lit(app.midi_mode, c.mauve).show(ui, right(34.0), nid("bar", "midi"));
        kit::help(&b, || tip(app, "midi", "Give keys and knobs to controls"));
        if b.clicked() {
            app.midi_mode ^= true;
        }
    }
    let on = app.running && !app.offline;
    let word = if on { "On" } else { "Off" };
    let b = if tight >= 4 { kit::icon(ic::POWER, "Sound engine") } else { kit::btn(word).icon(ic::POWER) };
    let b = b.lit(on, c.green).show(ui, right(if tight >= 4 { 34.0 } else { on_w }), nid("bar", "engine"));
    kit::help(&b, || tip(app, "engine", if on { "The sound engine is running. Click to turn it off." } else { "The sound engine is off. Click to turn it on." }));
    if b.clicked() {
        keys::engine(app);
    }
    let b = kit::icon(ic::PLUS, "Add a track").show(ui, right(34.0), nid("bar", "add"));
    kit::help(&b, || "Add a track, return or scene".into());
    if b.clicked() {
        let v = add_menu(app);
        app.menu = Some(Menu::under(b.rect, v));
    }
    let end = x;

    // Middle: views and transport share what is left.
    let icons = tight >= 1;
    let mut x = ((r.center().x - mid / 2.0).min(end - mid)).max(left).round();
    for (id, label, g, about) in views {
        let on = app.saved.view == id;
        let (w, b) = if icons { (34.0, kit::icon(g, label)) } else { (kit::btn(label).wants(ui.painter()), kit::btn(label)) };
        let b = b.lit(on, c.accent).show(ui, at(x, w), nid("view", id));
        kit::help(&b, || tip(app, id, about));
        if b.clicked() {
            app.saved.view = id.into();
        }
        x += w + 4.0;
    }
    x += 12.0;
    let (beat, playing) = app.beat();
    let b = kit::icon(ic::PLAY, "Play").lit(playing, c.green).show(ui, at(x, 34.0), nid("bar", "play"));
    kit::help(&b, || tip(app, "play", "Play or pause the arrangement"));
    if b.clicked() {
        app.post("/app/arr/transport", json!({"do": "toggle"}));
    }
    x += 40.0;
    let b = kit::icon(ic::STOP, "Stop").show(ui, at(x, 34.0), nid("bar", "stop"));
    kit::help(&b, || "Stop the arrangement and every clip".into());
    if b.clicked() {
        app.post("/app/arr/transport", json!({"do": "stop"}));
        app.post("/app/clips/stop", json!({}));
    }
    x += 40.0;
    let b = kit::icon(ic::REC, "Record").lit(app.recording, c.red).show(ui, at(x, 34.0), nid("bar", "record"));
    kit::help(&b, || tip(app, "record", if app.recording { "Stop recording" } else { "Record every armed track" }));
    if b.clicked() {
        keys::record(app);
    }
    x += 40.0;
    if tight < 6 {
        let b = kit::icon(ic::LOOP, "Loop").lit(app.ses.arr_loop.on, c.yellow).show(ui, at(x, 34.0), nid("bar", "loop"));
        kit::help(&b, || "Loop the marked part of the arrangement".into());
        if b.clicked() {
            flip_loop(app);
        }
        x += 40.0;
    }
    if tight < 3 {
        let pos = at(x, 70.0);
        kit::fill(ui.painter(), pos, kit::r_ctl(H), c.mantle);
        let b4 = beat.max(0.0);
        kit::text(ui.painter(), pos.shrink2(vec2(4.0, 0.0)), Align2::CENTER_CENTER, &format!("{}.{}.{}", (b4 / 4.0) as i64 + 1, (b4 % 4.0) as i64 + 1, (b4.fract() * 4.0) as i64 + 1), fb(12.5), c.text);
        x += 76.0;
    }
    let bpm = app.set_num("tempo_bpm", 120.0);
    let (b, v) = kit::number(ui, at(x, 70.0), nid("bar", "tempo"), bpm, (30.0, 300.0), 120.0, 0.25, &format!("{bpm:.1}"), "Tempo");
    kit::help(&b, || "Tempo in beats a minute. Drag, or click to type.".into());
    if let Some(v) = v {
        app.change("tempo_bpm", json!((v * 10.0).round() / 10.0));
    }
    x += 76.0;
    if tight >= 2 {
        return;
    }
    let b = kit::btn("Tap").show(ui, at(x, 46.0), nid("bar", "tap"));
    kit::help(&b, || tip(app, "tap", "Tap along to set the tempo"));
    if b.clicked() {
        keys::tap(app);
    }
}
