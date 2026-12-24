//! The pads page, and the panel that edits one sound.

use crate::app::{nid, App, Carry};
use crate::devices::nothing;
use crate::kit;
use crate::model::{db, db_text, gain, Clip, EnvPoint, Kind};
use crate::overlay::{item, on_right, Item, Menu};
use crate::theme::{parse_colour, f, fb, ic, ink_on, mix, pal};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Pos2, Rect, Sense, Stroke, Ui};
use serde_json::{json, Value};
use std::rc::Rc;

const PAD_H: f32 = 72.0;
pub const MODES: [(&str, &str); 4] = [("trigger", "Play from the start"), ("toggle", "Press to stop"), ("gate", "While held"), ("repeat", "Restart while held")];
const AFTER: [&str; 4] = ["Nothing", "Next clip", "Previous clip", "Stop the track"];

fn colour(c: &Clip, track: &str) -> Color32 {
    parse_colour(&c.color).or_else(|| parse_colour(track)).unwrap_or(pal().blue)
}

// ---- pads ----

pub fn show(app: &mut App, ui: &mut Ui, r: Rect) {
    let c = pal();
    kit::card(ui.painter(), r);
    let r = r.shrink(10.0);
    let ses = app.ses.clone();
    let tracks: Vec<_> = ses.shown_tracks().into_iter().filter(|(k, _)| matches!(k, Kind::Audio | Kind::Midi)).map(|(_, s)| s).collect();
    if tracks.is_empty() {
        nothing(ui, r, ic::MUSIC, "Add a track to put sounds on pads.");
        return;
    }
    // Every row of pads is one track; the first row on screen is under the bar.
    let bar = Rect::from_min_size(r.min, vec2(r.width(), 28.0));
    kit::text(ui.painter(), bar, Align2::LEFT_CENTER, "Pads", fb(14.0), c.text);
    let stop = kit::btn("Stop all").icon(ic::STOP);
    let w = stop.wants(ui.painter());
    let sr = Rect::from_min_size(pos2(bar.right() - w, bar.top()), vec2(w, 28.0));
    if stop.show(ui, sr, nid("pads", "stop")).clicked() {
        app.post("/app/clips/stop", json!({}));
    }
    let body = Rect::from_min_max(pos2(r.left(), bar.bottom() + 10.0), r.max);
    crate::overlay::scroll_on(ui, body, "pads", pal().base, |ui, at, w| {
        let cols = ((w + 8.0) / 148.0).floor().max(1.0) as usize;
        let pw = (w - (cols - 1) as f32 * 8.0) / cols as f32;
        let mut y = at.y;
        for t in &tracks {
            // One empty pad always waits at the end.
            let last = t.clips.iter().rposition(|c| c.is_some()).map_or(0, |n| n + 1);
            let n = last + 1;
            let lines = n.div_ceil(cols);
            let h = 24.0 + lines as f32 * (PAD_H + 8.0);
            let block = Rect::from_min_size(pos2(at.x, y), vec2(w, h));
            if ui.clip_rect().intersects(block) {
                let col = crate::session::strip_colour(t);
                let head = Rect::from_min_size(block.min, vec2(w, 20.0));
                ui.painter().circle_filled(pos2(head.left() + 6.0, head.center().y), 4.0, col);
                kit::text(ui.painter(), head.with_min_x(head.left() + 18.0), Align2::LEFT_CENTER, &t.name, fb(12.5), c.text);
                for i in 0..n {
                    let q = Rect::from_min_size(pos2(at.x + (i % cols) as f32 * (pw + 8.0), y + 24.0 + (i / cols) as f32 * (PAD_H + 8.0)), vec2(pw, PAD_H));
                    if ui.clip_rect().intersects(q) {
                        pad(app, ui, q, &t.id, &t.color, i, t.clips.get(i).and_then(|c| c.as_ref()));
                    }
                }
            }
            y += h + 8.0;
        }
        y - at.y
    });
}

fn pad(app: &mut App, ui: &mut Ui, r: Rect, track: &str, tint: &str, n: usize, clip: Option<&Clip>) {
    let c = pal();
    let id = nid("pad", &format!("{track}:{n}"));
    let resp = ui.interact(r, id, Sense::click_and_drag());
    let me = (track.to_string(), n);
    let chosen = app.slot.as_ref() == Some(&me);
    let Some(k) = clip else {
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Empty pad"));
        kit::edge_for(ui, r, 12.0, &resp, Some(if chosen { c.lavender } else { c.s0 }));
        kit::text(ui.painter(), r, Align2::CENTER_CENTER, ic::PLUS, f(18.0), c.dim);
        kit::help(&resp, || "Click to choose a sound, or drag one here".into());
        if resp.clicked() {
            app.slot = Some(me.clone());
            app.saved.browser = true;
            app.saved.browser_tab = "sounds".into();
        }
        over(app, ui, r, &me);
        on_right(app, &resp, |a| crate::session::clip_menu(a, track, n));
        return;
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &k.name));
    let on = app.playing(track, n);
    let col = colour(k, tint);
    let fill = if on { col } else { mix(c.s0, col, 0.22) };
    let ink = if on { ink_on(col) } else { c.text };
    kit::fill(ui.painter(), r, 12.0, fill);
    kit::edge_for(ui, r, 12.0, &resp, chosen.then_some(c.lavender));
    let inner = r.shrink(10.0);
    if app.rename.as_ref().is_some_and(|x| x.what == format!("clip:{track}:{n}")) {
        if let Some(Some(t)) = app.rename_box(ui, Rect::from_center_size(r.center(), vec2(inner.width(), 26.0)), &format!("clip:{track}:{n}")) {
            app.set_clip(track, n, json!({"name": t}));
        }
        return;
    }
    let p = ui.painter();
    p.text(inner.left_top() + vec2(6.0, 7.0), Align2::CENTER_CENTER, if on { ic::STOP } else { ic::PLAY }, f(12.0), ink);
    if k.looped {
        p.text(inner.right_top() + vec2(-6.0, 7.0), Align2::CENTER_CENTER, ic::LOOP, f(12.0), ink);
    }
    let name = Rect::from_min_max(pos2(inner.left(), inner.bottom() - 20.0), inner.max);
    let cut = kit::text(p, name, Align2::LEFT_CENTER, &k.name, fb(13.0), ink);
    if on {
        let at = app.levels.get(track).map_or(0.0, |l| l.pos).clamp(0.0, 1.0) as f32;
        let b = Rect::from_min_size(pos2(inner.left() + 20.0, inner.top() + 5.0), vec2((inner.width() - 42.0).max(0.0), 4.0));
        kit::fill(p, b, 2.0, mix(col, c.crust, 0.35));
        kit::fill(p, Rect::from_min_size(b.min, vec2(b.width() * at, 4.0)), 2.0, ink);
    }
    if cut {
        kit::help(&resp, || k.name.clone());
    }
    // A pad answers the press, not the let-go.
    if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
        app.slot = Some(me.clone());
        app.post("/app/clips/press", json!({"track": track, "slot": n}));
        ui.data_mut(|d| d.insert_temp(id, true));
    }
    if ui.input(|i| i.pointer.primary_released()) && ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false) {
        ui.data_mut(|d| d.remove::<bool>(id));
        app.post("/app/clips/release", json!({"track": track, "slot": n}));
    }
    over(app, ui, r, &me);
    on_right(app, &resp, |a| crate::session::clip_menu(a, track, n));
}

fn over(app: &mut App, ui: &Ui, r: Rect, me: &(String, usize)) {
    if let Some(Carry::Sound(file)) = &app.carry {
        if crate::session::target_edge(ui, r, 12.0) {
            let (file, me) = (file.clone(), me.clone());
            app.drop = Some(Rc::new(move |a| crate::session::add_sound(a, &me.0, me.1, &file)));
        }
    }
}

// ---- one sound ----

pub fn peaks(v: &Value) -> Vec<f32> {
    v["peaks"].as_array().map(|p| p.iter().map(|x| x.as_f64().unwrap_or(0.0) as f32).collect()).unwrap_or_default()
}

/// Draws a sound's shape. `from`/`to` are fractions of the whole sound.
pub fn wave(p: &egui::Painter, r: Rect, peaks: &[f32], from: f64, to: f64, col: Color32) {
    if peaks.is_empty() || r.width() < 2.0 || to <= from {
        return;
    }
    let seen = r.intersect(p.clip_rect());
    let mid = r.center().y;
    let mut x = seen.left().floor();
    let mut mesh = egui::Mesh::default();
    while x < seen.right() {
        let pos = |x: f32| (from + (to - from) * ((x - r.left()) / r.width()) as f64).rem_euclid(1.0);
        let i = (pos(x) * peaks.len() as f64) as usize;
        let j = ((pos(x + 2.0) * peaks.len() as f64) as usize).clamp(i, i + 64).min(peaks.len() - 1);
        let v = peaks[i.min(j)..=j].iter().cloned().fold(0.0, f32::max);
        let h = (v.min(1.0) * r.height() * 0.5).max(0.5);
        mesh.add_colored_rect(Rect::from_min_max(pos2(x, mid - h), pos2(x + 1.5, mid + h)), col);
        x += 2.0;
    }
    p.add(mesh);
}

pub fn pane(app: &mut App, ui: &mut Ui, r: Rect) {
    let c = pal();
    kit::card(ui.painter(), r);
    let r = r.shrink(10.0);
    let ses = app.ses.clone();
    let found = app.slot.clone().and_then(|(t, n)| {
        let s = ses.strip(&t)?;
        Some((t, n, s.color.clone(), s.clips.get(n)?.clone()?))
    });
    let Some((track, n, tint, k)) = found else {
        nothing(ui, r, ic::WAVE, "Choose a clip to see its sound.");
        return;
    };
    let col = colour(&k, &tint);
    let own = |s: &str| nid("clip", s);
    let top = Rect::from_min_size(r.min, vec2(r.width(), 28.0));
    // Name and play on the first line.
    let on = app.playing(&track, n);
    let play = Rect::from_min_size(top.min, vec2(28.0, 28.0));
    if kit::icon(if on { ic::STOP } else { ic::PLAY }, if on { "Stop" } else { "Play" }).lit(on, c.green).show(ui, play, own("play")).clicked() {
        if on {
            app.post("/app/clips/stop", json!({"track": track}));
        } else {
            app.post("/app/clips/press", json!({"track": track, "slot": n}));
        }
    }
    let nr = Rect::from_min_max(pos2(play.right() + 8.0, top.top()), pos2((play.right() + 260.0).min(top.right() - 72.0), top.bottom()));
    let what = format!("clip:{track}:{n}");
    match app.rename_box(ui, nr, &what) {
        Some(Some(t)) => app.set_clip(&track, n, json!({"name": t})),
        Some(None) => {}
        None => {
            let b = kit::btn(&k.name).left().quiet().show(ui, nr, own("name"));
            kit::help(&b, || "Click to rename".into());
            if b.clicked() {
                app.start_rename(what, &k.name);
            }
        }
    }
    let shut = Rect::from_min_size(pos2(top.right() - 28.0, top.top()), vec2(28.0, 28.0));
    if kit::icon(ic::CLOSE, "Close this panel").quiet().show(ui, shut, own("shut")).clicked() {
        app.saved.clip = false;
        app.save();
    }
    let dots = shut.translate(vec2(-36.0, 0.0));
    if kit::icon(ic::MORE, "More for this clip").quiet().show(ui, dots, own("more")).clicked() {
        app.menu = Some(Menu::under(dots, crate::session::clip_menu(app, &track, n)));
    }

    // Settings in a wrapping row; the wave takes what is left.
    let y0 = top.bottom() + 8.0;
    let mut at = pos2(r.left(), y0);
    let mut cell = |w: f32| {
        if at.x + w > r.right() && at.x > r.left() {
            at = pos2(r.left(), at.y + 50.0);
        }
        let q = Rect::from_min_size(at, vec2(w.min(r.width()), 44.0));
        at.x += w + 12.0;
        (Rect::from_min_size(q.min, vec2(q.width(), 16.0)), Rect::from_min_max(pos2(q.left(), q.top() + 18.0), q.max))
    };
    let say = |ui: &Ui, r: Rect, s: &str| {
        kit::text(ui.painter(), r, Align2::LEFT_CENTER, s, f(11.5), c.dim);
    };
    let set = |app: &mut App, v: Value| app.set_clip(&track, n, v);
    let (l, q) = cell(170.0);
    say(ui, l, "When pressed");
    let mode = MODES.iter().find(|m| m.0 == k.mode).unwrap_or(&MODES[0]);
    if kit::drop(ui, q, own("mode"), mode.1, "", "When pressed").clicked() {
        let v: Vec<Item> = MODES.iter().map(|(key, label)| {
            let t = track.clone();
            item(label, move |a| a.set_clip(&t, n, json!({"mode": key}))).tick(k.mode == *key)
        }).collect();
        app.menu = Some(Menu::under(q, v));
    }
    let (l, q) = cell(74.0);
    say(ui, l, "Volume");
    let now = db(k.gain);
    if let (_, Some(v)) = kit::number(ui, q, own("gain"), now, (-60.0, 12.0), 0.0, 0.2, &db_text(now), "Clip volume") {
        set(app, json!({"gain": gain(v)}));
    }
    let (l, q) = cell(74.0);
    say(ui, l, "Pitch");
    if let (_, Some(v)) = kit::number(ui, q, own("pitch"), k.pitch, (-24.0, 24.0), 0.0, 0.1, &format!("{:+.1} st", k.pitch), "Pitch in semitones") {
        set(app, json!({"pitch": (v * 10.0).round() / 10.0}));
    }
    for (name, key, now) in [("Loop", "loop", k.looped), ("Keep length", "warp", k.warp)] {
        let (l, q) = cell(84.0);
        say(ui, l, name);
        let b = kit::switch(ui, Rect::from_min_size(q.min, vec2(44.0, q.height())), own(key), now, name);
        if key == "warp" {
            kit::help(&b, || "Changing the pitch doesn't change how long it plays".into());
        }
        if b.clicked() {
            set(app, json!({key: !now}));
        }
    }
    let (l, q) = cell(150.0);
    say(ui, l, "When it finishes");
    let after = AFTER[(k.follow as usize).min(3)];
    if kit::drop(ui, q, own("after"), after, "", "When it finishes").clicked() {
        let v = AFTER.iter().enumerate().map(|(i, s)| {
            let t = track.clone();
            item(s, move |a| a.set_clip(&t, n, json!({"follow": i}))).tick(i == k.follow as usize)
        }).collect();
        app.menu = Some(Menu::under(q, v));
    }
    if k.follow > 0 {
        let (l, q) = cell(74.0);
        say(ui, l, "After plays");
        if let (_, Some(v)) = kit::number(ui, q, own("count"), k.follow_count.max(1) as f32, (1.0, 64.0), 1.0, 0.05, &k.follow_count.max(1).to_string(), "How many plays first") {
            set(app, json!({"follow_count": v.round() as u8}));
        }
        let (l, q) = cell(74.0);
        say(ui, l, "Chance");
        if let (_, Some(v)) = kit::number(ui, q, own("chance"), k.follow_chance as f32, (0.0, 100.0), 100.0, 0.5, &format!("{}%", k.follow_chance), "How often it happens") {
            set(app, json!({"follow_chance": v.round() as u8}));
        }
    }
    let box_ = Rect::from_min_max(pos2(r.left(), at.y + 52.0), r.max);
    if box_.height() < 36.0 {
        return;
    }
    envelope(app, ui, box_, &track, n, &k, col, on);
}

fn env_at(pts: &[EnvPoint], t: f32) -> f32 {
    match pts.iter().position(|p| p.t >= t) {
        None => pts.last().map_or(1.0, |p| p.v),
        Some(0) => pts[0].v,
        Some(i) => {
            let (a, b) = (&pts[i - 1], &pts[i]);
            a.v + (b.v - a.v) * ((t - a.t) / (b.t - a.t).max(1e-6))
        }
    }
}

/// The sound with its volume line on top: click adds a point, drag moves it,
/// double-click takes it away.
#[allow(clippy::too_many_arguments)]
fn envelope(app: &mut App, ui: &mut Ui, r: Rect, track: &str, n: usize, k: &Clip, col: Color32, on: bool) {
    let c = pal();
    let path = format!("/app/clips/wave?track={track}&slot={n}");
    app.need_owned(&path);
    let d = app.doc(&path);
    let secs = d["seconds"].as_f64().unwrap_or(0.0) as f32;
    let pk = peaks(&d);
    kit::fill(ui.painter(), r, 10.0, c.mantle);
    ui.painter().rect_stroke(r, 10.0, Stroke::new(2.0, c.s0), egui::StrokeKind::Inside);
    let inner = r.shrink2(vec2(10.0, 8.0));
    if pk.is_empty() || secs <= 0.0 {
        let gone = d["error"].as_str().is_some();
        kit::text(ui.painter(), inner, Align2::CENTER_CENTER, if gone { "This sound file is missing." } else { "Reading the sound" }, f(12.5), c.dim);
        return;
    }
    wave(ui.painter(), inner, &pk, 0.0, 1.0, mix(c.mantle, col, 0.65));
    let id = nid("clip", "env");
    let resp = ui.interact(inner, id, Sense::click_and_drag());
    let place = |p: &EnvPoint| pos2(inner.left() + p.t / secs * inner.width(), inner.bottom() - p.v.clamp(0.0, 1.0) * inner.height());
    let back = |q: Pos2| EnvPoint { t: ((q.x - inner.left()) / inner.width()).clamp(0.0, 1.0) * secs, v: ((inner.bottom() - q.y) / inner.height()).clamp(0.0, 1.0) };
    let held: Option<(usize, Vec<EnvPoint>)> = ui.data(|d| d.get_temp(id));
    let mut pts = held.as_ref().map_or_else(|| k.envelope.clone(), |h| h.1.clone());
    let near = |pts: &[EnvPoint], q: Pos2| pts.iter().position(|p| place(p).distance(q) < 9.0);
    let mouse = resp.interact_pointer_pos();
    if let Some(q) = mouse.filter(|_| resp.drag_started()) {
        let from = ui.input(|i| i.pointer.press_origin()).unwrap_or(q);
        let i = near(&pts, from).unwrap_or_else(|| {
            let e = back(from);
            let i = pts.iter().position(|p| p.t > e.t).unwrap_or(pts.len());
            pts.insert(i, e);
            i
        });
        ui.data_mut(|d| d.insert_temp(id, (i, pts.clone())));
    } else if let (Some((i, _)), Some(q), true) = (&held, mouse, resp.dragged()) {
        let mut e = back(q);
        let lo = if *i > 0 { pts[i - 1].t } else { 0.0 };
        let hi = pts.get(i + 1).map_or(secs, |p| p.t);
        e.t = e.t.clamp(lo, hi);
        pts[*i] = e;
        ui.data_mut(|d| d.insert_temp(id, (*i, pts.clone())));
    }
    if resp.drag_stopped() && held.is_some() {
        ui.data_mut(|d| d.remove::<(usize, Vec<EnvPoint>)>(id));
        app.set_clip(track, n, json!({"envelope": pts}));
    } else if let Some(q) = mouse.filter(|_| resp.double_clicked()) {
        if let Some(i) = near(&pts, q) {
            pts.remove(i);
            app.set_clip(track, n, json!({"envelope": pts}));
        }
    } else if let Some(q) = mouse.filter(|_| resp.clicked()) {
        if near(&pts, q).is_none() {
            let e = back(q);
            let i = pts.iter().position(|p| p.t > e.t).unwrap_or(pts.len());
            pts.insert(i, e);
            app.set_clip(track, n, json!({"envelope": pts}));
        }
    }
    let p = ui.painter();
    if pts.is_empty() {
        p.hline(inner.x_range(), inner.top() + 1.0, Stroke::new(1.5, c.dim));
    } else {
        let mut l = vec![pos2(inner.left(), inner.bottom() - env_at(&pts, 0.0) * inner.height())];
        l.extend(pts.iter().map(place));
        l.push(pos2(inner.right(), inner.bottom() - env_at(&pts, secs) * inner.height()));
        p.add(egui::Shape::line(l, Stroke::new(2.0, c.yellow)));
        for e in &pts {
            p.circle_filled(place(e), 4.5, c.yellow);
        }
    }
    if on {
        let at = app.levels.get(track).map_or(0.0, |l| l.pos).clamp(0.0, 1.0) as f32;
        p.vline(inner.left() + at * inner.width(), inner.y_range(), Stroke::new(2.0, c.text));
    }
    kit::help(&resp, || "Click to add a volume point, drag to move it, double-click to remove it".into());
    on_right(app, &resp, |_| {
        let t = track.to_string();
        vec![item("Clear the volume line", move |a| a.set_clip(&t, n, json!({"envelope": []}))).icon(ic::TRASH)]
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_volume_line_is_straight_between_points() {
        let p = [EnvPoint { t: 1.0, v: 0.0 }, EnvPoint { t: 3.0, v: 1.0 }];
        assert_eq!(env_at(&p, 0.0), 0.0);
        assert_eq!(env_at(&p, 2.0), 0.5);
        assert_eq!(env_at(&p, 9.0), 1.0);
        assert_eq!(env_at(&[], 9.0), 1.0);
    }
}
