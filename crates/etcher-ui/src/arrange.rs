//! The arrangement: sounds laid out along a time line.

use crate::app::{nid, App, Carry};
use crate::clips::{peaks, wave};
use crate::devices::nothing;
use crate::kit;
use crate::model::{db, db_text, fader_db, fader_pos, gain, pan_text, ArrClip, AutoPoint, Kind, Strip};
use crate::overlay::{item, line, more, on_right, Item, Menu};
use crate::theme::{parse_colour, f, fb, ic, mix, pal};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Pos2, Rect, Sense, Stroke, Ui};
use serde_json::json;
use std::rc::Rc;

const HEADS: f32 = 176.0;
const RULER: f32 = 26.0;
const AUTO: f32 = 44.0;
/// Snap steps in beats, with what each is called.
const GRID: [(f64, &str); 6] = [(4.0, "1 bar"), (2.0, "Half bar"), (1.0, "1 beat"), (0.5, "Half beat"), (0.25, "Quarter beat"), (0.0, "Off")];

#[derive(Clone, Copy, PartialEq)]
enum Grip {
    Move,
    Left,
    Right,
}

#[derive(Clone)]
struct Held {
    track: String,
    grip: Grip,
    was: ArrClip,
    now: ArrClip,
    to: String,
    copy: bool,
}

pub fn snap(b: f64, step: f64) -> f64 {
    if step > 0.0 { (b / step).round() * step } else { b }.max(0.0)
}

/// One end of a clip pulled to `b`; the sound underneath stays where it was.
pub fn trim(c: &ArrClip, left: bool, b: f64, tempo: f64) -> ArrClip {
    let mut n = c.clone();
    let end = c.start + c.len;
    if left {
        let reach = c.start - c.offset * tempo / 60.0;
        let b = b.clamp(reach.max(0.0), end - 0.05);
        n.offset = (c.offset + (b - c.start) * 60.0 / tempo).max(0.0);
        n.start = b;
        n.len = end - b;
    } else {
        n.len = (b - c.start).max(0.05);
    }
    n
}

/// A clip cut in two at beat `b`.
pub fn split(c: &ArrClip, b: f64, tempo: f64, id: String) -> Option<(ArrClip, ArrClip)> {
    if b <= c.start + 0.01 || b >= c.start + c.len - 0.01 {
        return None;
    }
    let mut l = c.clone();
    l.len = b - c.start;
    let mut r = trim(c, true, b, tempo);
    r.id = id;
    Some((l, r))
}

fn fresh(app: &App) -> String {
    let used = |id: &str| app.ses.tracks.iter().any(|t| t.arr.iter().any(|c| c.id == id));
    (1..).map(|n| format!("c{n}")).find(|id| !used(id)).unwrap()
}

fn tempo(app: &App) -> f64 {
    app.setting("tempo_bpm").as_f64().unwrap_or(120.0).max(20.0)
}

fn grid(app: &App, ui: &Ui) -> f64 {
    if ui.input(|i| i.modifiers.alt) { 0.0 } else { app.saved.arr_snap }
}

fn edit(app: &mut App, track: &str, change: impl FnOnce(&mut Vec<ArrClip>)) {
    let Some(mut v) = app.ses.strip(track).map(|t| t.arr.clone()) else { return };
    change(&mut v);
    v.sort_by(|a, b| a.start.total_cmp(&b.start));
    app.set_lane(track, v);
}

pub fn delete(app: &mut App) {
    if let Some((t, id)) = app.arr.take() {
        let before = app.ses.strip(&t).map(|s| s.arr.clone()).unwrap_or_default();
        edit(app, &t, |v| v.retain(|c| c.id != id));
        app.toast_with("Clip deleted", "Undo", move |a| a.set_lane(&t, before.clone()));
    }
}

fn cut(app: &mut App, track: &str, id: &str, b: f64) {
    let (bpm, new) = (tempo(app), fresh(app));
    edit(app, track, |v| {
        if let Some(i) = v.iter().position(|c| c.id == id) {
            if let Some((l, r)) = split(&v[i], b, bpm, new) {
                v[i] = l;
                v.insert(i + 1, r);
            }
        }
    });
}

fn duplicate(app: &mut App, track: &str, id: &str) {
    let new = fresh(app);
    let sel = new.clone();
    edit(app, track, |v| {
        if let Some(mut c) = v.iter().find(|c| c.id == id).cloned() {
            c.start += c.len;
            c.id = new;
            v.push(c);
        }
    });
    app.arr = Some((track.into(), sel));
}

fn add(app: &mut App, track: &str, file: &str, beat: f64) {
    let stem = file.rsplit(['/', '\\']).next().unwrap_or(file).to_string();
    let d = app.doc(crate::app::FILES);
    let secs = d["files"].as_array().and_then(|v| v.iter().find(|x| x["name"] == json!(stem))).and_then(|x| x["seconds"].as_f64()).unwrap_or(4.0);
    let id = fresh(app);
    let clip = ArrClip { id: id.clone(), name: stem.rsplit_once('.').map_or(stem.clone(), |x| x.0.into()), file: file.into(), start: beat, len: (secs * tempo(app) / 60.0).max(0.25), offset: 0.0, gain: 1.0, looped: false, color: String::new(), mute: false };
    edit(app, track, |v| v.push(clip));
    app.arr = Some((track.into(), id));
}

fn clip_items(app: &App, track: &str, id: &str) -> Vec<Item> {
    let Some(c) = app.ses.strip(track).and_then(|t| t.arr.iter().find(|c| c.id == id)) else { return vec![] };
    let own = || (track.to_string(), id.to_string());
    let change = |f: fn(&mut ArrClip)| {
        let (t, i) = own();
        move |a: &mut App| edit(a, &t, |v| v.iter_mut().filter(|c| c.id == i).for_each(f))
    };
    let (beat, _) = app.beat();
    let (t, i) = own();
    let mut v = vec![item("Cut at the playhead", move |a| cut(a, &t, &i, beat)).icon(ic::EDIT).when(beat > c.start && beat < c.start + c.len)];
    let (t, i) = own();
    v.push(item("Duplicate", move |a| duplicate(a, &t, &i)).icon(ic::PLUS));
    v.push(item("Loop the sound", change(|c| c.looped = !c.looped)).tick(c.looped).stay());
    v.push(item("Mute", change(|c| c.mute = !c.mute)).tick(c.mute).stay());
    let (t, i) = own();
    v.push(more("Colour", crate::session::colour_menu(&c.color, move |a, k| edit(a, &t, |v| v.iter_mut().filter(|c| c.id == i).for_each(|c| c.color = k.into())))).dot(parse_colour(&c.color).unwrap_or(pal().blue)));
    v.push(line());
    let me = own();
    v.push(item("Delete", move |a| {
        a.arr = Some(me.clone());
        delete(a);
    }).icon(ic::TRASH));
    v
}

pub fn show(app: &mut App, ui: &mut Ui, r: Rect) {
    let c = pal();
    kit::card(ui.painter(), r);
    let r = r.shrink(10.0);
    let own = |s: &str| nid("arr", s);
    let ses = app.ses.clone();
    let (beat, playing) = app.beat();
    let bar = Rect::from_min_size(r.min, vec2(r.width(), 28.0));
    let step = app.saved.arr_snap;

    // Tools.
    let mut x = bar.left();
    let mut spot = |w: f32| {
        let q = Rect::from_min_size(pos2(x, bar.top()), vec2(w, 28.0));
        x += w + 8.0;
        q
    };
    if kit::icon(ic::LEFT, "Back to the start").show(ui, spot(28.0), own("back")).clicked() {
        app.post("/app/arr/transport", json!({"do": "back"}));
    }
    if kit::icon(if playing { ic::STOP } else { ic::PLAY }, if playing { "Stop" } else { "Play" }).lit(playing, c.green).show(ui, spot(28.0), own("play")).clicked() {
        app.post("/app/arr/transport", json!({"do": "toggle"}));
    }
    let lp = ses.arr_loop.clone();
    if kit::icon(ic::LOOP, "Loop the marked part").lit(lp.on, c.mauve).show(ui, spot(28.0), own("loop")).clicked() {
        let len = if lp.len > 0.0 { lp.len } else { 16.0 };
        app.post("/app/arr/loop", json!({"on": !lp.on, "start": lp.start, "len": len}));
    }
    let q = spot(124.0);
    let label = GRID.iter().find(|g| g.0 == step).map_or("1 beat", |g| g.1);
    if kit::drop(ui, q, own("grid"), label, "", "Snap to").clicked() {
        app.menu = Some(Menu::under(q, GRID.iter().map(|&(s, n)| {
            item(n, move |a| {
                a.saved.arr_snap = s;
                a.save();
            })
            .tick(s == step)
        }).collect()));
    }
    let follow = app.saved.arr_follow;
    if kit::icon(ic::RIGHT, "Follow the playhead").lit(follow, c.blue).show(ui, spot(28.0), own("follow")).clicked() {
        app.saved.arr_follow = !follow;
        app.save();
    }
    let at = format!("{}.{}", (beat / 4.0) as i64 + 1, (beat % 4.0) as i64 + 1);
    kit::text(ui.painter(), spot(64.0), Align2::LEFT_CENTER, &at, fb(14.0), c.text);
    let zr = Rect::from_min_size(pos2(bar.right() - 160.0, bar.top()), vec2(160.0, 28.0));
    let z = ((app.saved.arr_zoom / 2.0).ln() / 80f32.ln()).clamp(0.0, 1.0);
    if zr.left() > x {
        if let (_, Some(v)) = kit::bar(ui, zr, own("zoom"), z, 0.45, c.blue, "Zoom", &format!("{:.0}%", app.saved.arr_zoom / 14.0 * 100.0), true, "Zoom") {
            app.saved.arr_zoom = 2.0 * 80f32.powf(v);
            app.save();
        }
    }

    let body = Rect::from_min_max(pos2(r.left(), bar.bottom() + 10.0), r.max);
    let tracks: Vec<&Strip> = ses.shown_tracks().into_iter().filter(|(k, _)| matches!(k, Kind::Audio | Kind::Midi)).map(|(_, s)| s).collect();
    if tracks.is_empty() {
        nothing(ui, body, ic::WAVE, "Add a track to start an arrangement.");
        return;
    }
    let lanes = Rect::from_min_max(pos2(body.left() + HEADS + 8.0, body.top() + RULER), body.max);
    let ruler = Rect::from_min_max(pos2(lanes.left(), body.top()), pos2(lanes.right(), lanes.top()));

    // Where the view is: `sx` beats from the left, `sy` points from the top.
    let (mut sx, mut sy): (f32, f32) = ui.data(|d| d.get_temp(own("view"))).unwrap_or((0.0, 0.0));
    let mut ppb = app.saved.arr_zoom.clamp(2.0, 160.0);
    let lane_h = app.saved.lane_h.clamp(40.0, 200.0);
    let shows: Vec<Option<&str>> = tracks.iter().map(|t| ["volume", "pan"].into_iter().find(|w| app.saved.open.contains(&format!("arr:{w}:{}", t.id)))).collect();
    let tall: f32 = shows.iter().map(|s| lane_h + 4.0 + if s.is_some() { AUTO } else { 0.0 }).sum();
    if let Some(m) = ui.input(|i| i.pointer.hover_pos()).filter(|m| body.contains(*m) && app.menu.is_none() && app.dialog.is_none()) {
        let (d, zoom, mods) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers));
        if zoom != 1.0 {
            let b = sx + (m.x - lanes.left()) / ppb;
            ppb = (ppb * zoom).clamp(2.0, 160.0);
            app.saved.arr_zoom = ppb;
            sx = b - (m.x - lanes.left()) / ppb;
        } else if mods.shift {
            sx -= (d.x + d.y) / ppb;
        } else {
            sx -= d.x / ppb;
            sy -= d.y;
        }
    }
    if playing && follow {
        let px = (beat as f32 - sx) * ppb;
        if px < 0.0 || px > lanes.width() * 0.9 {
            sx = beat as f32 - lanes.width() * 0.1 / ppb;
        }
    }
    sx = sx.max(0.0);
    sy = sy.clamp(0.0, (tall - lanes.height()).max(0.0));
    ui.data_mut(|d| d.insert_temp(own("view"), (sx, sy)));
    let to_x = move |b: f64| lanes.left() + (b as f32 - sx) * ppb;
    let to_b = move |x: f32| (sx + (x - lanes.left()) / ppb).max(0.0) as f64;

    // Ruler: click to jump, drag to mark a loop.
    let rr = ui.interact(ruler, own("ruler"), Sense::click_and_drag());
    kit::help(&rr, || "Click to jump there, drag to mark a part to loop".into());
    let g = if step > 0.0 { step } else { 1.0 };
    if rr.clicked() {
        if let Some(q) = rr.interact_pointer_pos() {
            app.post("/app/arr/transport", json!({"do": "seek", "beat": snap(to_b(q.x), grid(app, ui))}));
        }
    }
    let mut mark = lp.clone();
    if rr.dragged() || rr.drag_stopped() {
        if let (Some(a), Some(q)) = (ui.input(|i| i.pointer.press_origin()), rr.interact_pointer_pos()) {
            let (a, b) = (snap(to_b(a.x), g), snap(to_b(q.x), g));
            mark.on = true;
            mark.start = a.min(b);
            mark.len = (a - b).abs().max(g);
            if rr.drag_stopped() {
                app.post("/app/arr/loop", json!({"on": true, "start": mark.start, "len": mark.len}));
            }
        }
    }
    let p = ui.painter().with_clip_rect(ruler.intersect(ui.clip_rect()));
    if mark.len > 0.0 {
        let m = Rect::from_min_max(pos2(to_x(mark.start), ruler.top() + 2.0), pos2(to_x(mark.start + mark.len), ruler.top() + 8.0));
        kit::fill(&p, m, 3.0, if mark.on { c.mauve } else { c.s1 });
    }
    // Numbers never crowd: the gap doubles until they fit.
    let mut every = 1.0f64;
    while (every * 4.0) as f32 * ppb < 44.0 {
        every *= 2.0;
    }
    let lines = ui.painter().with_clip_rect(lanes.intersect(ui.clip_rect()));
    let mut b = (sx as f64 / (every * 4.0)).floor() * every * 4.0;
    while to_x(b) < lanes.right() {
        p.text(pos2(to_x(b) + 4.0, ruler.bottom() - 3.0), Align2::LEFT_BOTTOM, format!("{}", (b / 4.0) as i64 + 1), f(11.0), c.dim);
        lines.vline(to_x(b), lanes.y_range(), Stroke::new(1.0, c.s0));
        b += every * 4.0;
    }

    let mut held: Option<Held> = ui.data(|d| d.get_temp(own("held")));
    let mut y = lanes.top() - sy;
    let clip = ui.clip_rect().intersect(Rect::from_min_max(pos2(body.left(), lanes.top()), body.max));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt("lanes"));
    child.set_clip_rect(clip);
    let mut drop_to: Option<String> = None;
    let mut ghost: Option<(Rect, ArrClip, Color32)> = None;
    for (t, auto) in tracks.iter().zip(&shows) {
        let h = lane_h + if auto.is_some() { AUTO } else { 0.0 };
        let row = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), h));
        y += h + 4.0;
        let under = ui.input(|i| i.pointer.hover_pos()).is_some_and(|m| m.y >= row.top() && m.y < row.bottom() + 4.0);
        if under {
            drop_to = Some(t.id.clone());
        }
        if !row.intersects(clip) {
            continue;
        }
        head_box(app, &mut child, Rect::from_min_size(row.min, vec2(HEADS, h)), t, *auto);
        let lane = Rect::from_min_max(pos2(lanes.left(), row.top()), pos2(lanes.right(), row.top() + lane_h));
        let mut lu = child.new_child(egui::UiBuilder::new().max_rect(lane).id_salt(&t.id));
        lu.set_clip_rect(clip.intersect(Rect::from_min_max(pos2(lanes.left(), clip.top()), pos2(lanes.right(), clip.bottom()))));
        lu.painter().hline(lanes.x_range(), row.bottom() + 2.0, Stroke::new(1.0, c.s0));
        let bg = lu.interact(lane, nid("lane", &t.id), Sense::click());
        if bg.clicked() {
            app.arr = None;
            app.pick(&t.id, false, false);
        }
        if let Some(Carry::Sound(file)) = &app.carry {
            if crate::session::target_edge(&lu, lane, 8.0) {
                let m = ui.input(|i| i.pointer.hover_pos()).unwrap_or_default();
                let (t, file, b) = (t.id.clone(), file.clone(), snap(to_b(m.x), grid(app, ui)));
                app.drop = Some(Rc::new(move |a| add(a, &t, &file, b)));
            }
        }
        let tint = crate::session::strip_colour(t);
        for k in &t.arr {
            let mine = held.as_ref().filter(|h| h.track == t.id && h.was.id == k.id).cloned();
            let k2 = mine.as_ref().filter(|h| !h.copy).map_or(k, |h| &h.now);
            let q = Rect::from_min_max(pos2(to_x(k2.start), lane.top() + 2.0), pos2(to_x(k2.start + k2.len).max(to_x(k2.start) + 3.0), lane.bottom() - 2.0));
            let col = parse_colour(&k.color).unwrap_or(tint);
            let gone = mine.as_ref().is_some_and(|h| h.grip == Grip::Move && h.to != t.id && !h.copy);
            if !gone && q.intersects(lu.clip_rect()) || mine.is_some() {
                one(app, &mut lu, q, &t.id, k, k2, col, &mut held, &to_b, gone);
            }
        }
        if let Some(h) = held.as_ref().filter(|h| h.grip == Grip::Move && h.to == t.id && (h.copy || h.track != t.id)) {
            let q = Rect::from_min_max(pos2(to_x(h.now.start), lane.top() + 2.0), pos2(to_x(h.now.start + h.now.len), lane.bottom() - 2.0));
            ghost = Some((q, h.now.clone(), tint));
        }
        if let Some(what) = auto {
            let a = Rect::from_min_max(pos2(lanes.left(), lane.bottom()), pos2(lanes.right(), row.bottom()));
            line_of(app, &mut lu, a, t, what, &to_x, &to_b);
        }
    }
    if let Some((q, k, col)) = ghost {
        let p = child.painter().with_clip_rect(clip.with_min_x(lanes.left()));
        kit::fill(&p, q, 6.0, mix(c.base, col, 0.3));
        p.rect_stroke(q, 6.0, Stroke::new(2.0, c.lavender), egui::StrokeKind::Inside);
        kit::text(&p, q.shrink2(vec2(8.0, 0.0)).with_max_y(q.top() + 20.0), Align2::LEFT_CENTER, &k.name, f(12.0), c.text);
    }

    // Moving a clip: follow the pointer, and land when it is let go.
    if let Some(mut h) = held {
        let (m, from, down, copy) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.press_origin(), i.pointer.primary_down(), i.modifiers.ctrl));
        if let (Some(m), Some(from), true) = (m, from, down) {
            let by = ((m.x - from.x) / ppb) as f64;
            let g = grid(app, ui);
            match h.grip {
                Grip::Move => {
                    h.now.start = snap(h.was.start + by, g);
                    h.to = drop_to.unwrap_or(h.to);
                    h.copy = copy;
                }
                Grip::Left => h.now = trim(&h.was, true, snap(h.was.start + by, g), tempo(app)),
                Grip::Right => h.now = trim(&h.was, false, snap(h.was.start + h.was.len + by, g), tempo(app)),
            }
            ui.data_mut(|d| d.insert_temp(own("held"), h));
        } else {
            ui.data_mut(|d| d.remove::<Held>(own("held")));
            if h.now != h.was || h.to != h.track {
                let id = if h.copy { fresh(app) } else { h.was.id.clone() };
                let mut n = h.now.clone();
                n.id = id.clone();
                if !h.copy {
                    edit(app, &h.track, |v| v.retain(|c| c.id != h.was.id));
                }
                edit(app, &h.to, |v| v.push(n));
                app.arr = Some((h.to, id));
            }
        }
        ui.ctx().request_repaint();
    }

    let px = to_x(beat);
    if lanes.x_range().contains(px) {
        ui.painter().vline(px, egui::Rangef::new(ruler.top() + 8.0, lanes.bottom()), Stroke::new(2.0, c.text));
    }
    if tracks.iter().all(|t| t.arr.is_empty()) && app.carry.is_none() {
        let y = (lanes.top() + tall - sy + 40.0).min(lanes.bottom() - 24.0);
        kit::text(ui.painter(), Rect::from_center_size(pos2(lanes.center().x, y), vec2(lanes.width() - 24.0, 24.0)), Align2::CENTER_CENTER, "Drag sounds here from the browser", f(13.0), c.dim);
    }
}

fn head_box(app: &mut App, ui: &mut Ui, r: Rect, t: &Strip, auto: Option<&str>) {
    let c = pal();
    let r = r.shrink2(vec2(0.0, 1.0));
    let id = nid("arrhead", &t.id);
    let resp = ui.interact(r, id, Sense::click());
    kit::fill(ui.painter(), r, 8.0, c.mantle);
    kit::edge_for(ui, r, 8.0, &resp, Some(if app.is_sel(&t.id) { c.lavender } else { c.s0 }));
    let col = crate::session::strip_colour(t);
    ui.painter().circle_filled(pos2(r.left() + 14.0, r.top() + 16.0), 4.0, col);
    let name = Rect::from_min_max(pos2(r.left() + 26.0, r.top() + 4.0), pos2(r.right() - 8.0, r.top() + 28.0));
    if kit::text(ui.painter(), name, Align2::LEFT_CENTER, &t.name, fb(12.5), c.text) {
        kit::help(&resp, || t.name.clone());
    }
    if resp.clicked() {
        let m = ui.input(|i| i.modifiers);
        app.pick(&t.id, m.ctrl, m.shift);
    }
    // Names stay readable on short lanes: buttons only when there is a second line.
    if r.height() >= 58.0 {
        let y = r.top() + 30.0;
        let at = |i: f32, w: f32| Rect::from_min_size(pos2(r.left() + 8.0 + i, y), vec2(w, 22.0));
        if kit::btn("M").lit(t.mute, c.peach).show(ui, at(0.0, 26.0), nid("arrmute", &t.id)).clicked() {
            app.flip(&t.id, "mute", false);
        }
        if kit::btn("S").lit(t.solo, c.blue).show(ui, at(32.0, 26.0), nid("arrsolo", &t.id)).clicked() {
            app.flip(&t.id, "solo", ui.input(|i| i.modifiers.ctrl));
        }
        let q = at(64.0, r.width() - 80.0);
        let label = match auto { Some("volume") => "Volume", Some(_) => "Pan", None => "Line: off" };
        if kit::drop(ui, q, nid("arrauto", &t.id), label, "", "Line to draw").clicked() {
            app.menu = Some(Menu::under(q, [("", "Off"), ("volume", "Volume"), ("pan", "Pan")].iter().map(|&(k, n)| {
                let id = t.id.clone();
                item(n, move |a| {
                    for w in ["volume", "pan"] {
                        a.saved.open.remove(&format!("arr:{w}:{id}"));
                    }
                    if !k.is_empty() {
                        a.saved.open.insert(format!("arr:{k}:{id}"));
                    }
                    a.save();
                }).tick(auto.unwrap_or("") == k)
            }).collect()));
        }
    }
    on_right(app, &resp, |a| crate::session::strip_menu(a, &t.id));
}

#[allow(clippy::too_many_arguments)]
fn one(app: &mut App, ui: &mut Ui, q: Rect, track: &str, k: &ArrClip, now: &ArrClip, col: Color32, held: &mut Option<Held>, to_b: &dyn Fn(f32) -> f64, gone: bool) {
    let c = pal();
    let id = nid("arrclip", &format!("{track}:{}", k.id));
    let resp = ui.interact(q, id, Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &k.name));
    let edge = if q.width() > 24.0 { 7.0 } else { 0.0 };
    let grip = |x: f32| if x < q.left() + edge { Grip::Left } else if x > q.right() - edge { Grip::Right } else { Grip::Move };
    if let Some(m) = resp.hover_pos() {
        ui.ctx().set_cursor_icon(if grip(m.x) == Grip::Move { egui::CursorIcon::Grab } else { egui::CursorIcon::ResizeHorizontal });
    }
    if resp.drag_started() && held.is_none() {
        let x = ui.input(|i| i.pointer.press_origin()).map_or(q.center().x, |m| m.x);
        app.arr = Some((track.into(), k.id.clone()));
        *held = Some(Held { track: track.into(), grip: grip(x), was: k.clone(), now: k.clone(), to: track.into(), copy: false });
        ui.data_mut(|d| d.insert_temp(nid("arr", "held"), held.clone().unwrap()));
    }
    if resp.clicked() {
        app.arr = Some((track.into(), k.id.clone()));
        app.pick(track, false, false);
    }
    if resp.double_clicked() {
        if let Some(m) = resp.interact_pointer_pos() {
            let b = snap(to_b(m.x), grid(app, ui));
            cut(app, track, &k.id, b);
        }
    }
    on_right(app, &resp, |a| clip_items(a, track, &k.id));
    if gone {
        return;
    }
    let sel = app.arr.as_ref().is_some_and(|(t, i)| t == track && *i == k.id);
    let fill = if k.mute { c.s0 } else { mix(c.base, col, 0.28) };
    let ink = if k.mute { c.dim } else { c.text };
    kit::fill(ui.painter(), q, 6.0, fill);
    let head = 18.0;
    let area = Rect::from_min_max(pos2(q.left() + 2.0, q.top() + head), q.max - vec2(2.0, 3.0));
    if area.height() > 8.0 && area.width() > 3.0 {
        let path = format!("/app/arr/wave?track={track}&id={}&n=600", k.id);
        app.need_owned(&path);
        let d = app.doc(&path);
        let secs = d["seconds"].as_f64().unwrap_or(0.0);
        if secs > 0.0 {
            let long = now.len * 60.0 / tempo(app);
            let mut a = area;
            let mut to = (now.offset + long) / secs;
            if !k.looped && to > 1.0 {
                // The sound ends before the clip does: leave the rest empty.
                let part = ((secs - now.offset) / long).clamp(0.0, 1.0) as f32;
                a.set_right(area.left() + area.width() * part);
                to = 1.0;
            }
            wave(&ui.painter().with_clip_rect(ui.clip_rect()), a, &peaks(&d), now.offset / secs, to - 1e-9, if k.mute { c.s2 } else { mix(c.base, col, 0.85) });
        }
    }
    kit::edge_for(ui, q, 6.0, &resp, Some(if sel { c.lavender } else { mix(c.base, col, 0.6) }));
    let left = q.left().max(ui.clip_rect().left());
    let name = Rect::from_min_max(pos2(left + 7.0, q.top() + 1.0), pos2(q.right() - 6.0, q.top() + head));
    if name.width() > 12.0 {
        let g = kit::elide(ui.painter(), &k.name, f(11.5), ink, name.width());
        ui.painter().galley(pos2(name.left(), name.center().y - g.size().y / 2.0), g, ink);
    }
    kit::help(&resp, || format!("{}. Drag to move, hold Ctrl to copy, double-click to cut.", k.name));
}

fn line_of(app: &mut App, ui: &mut Ui, r: Rect, t: &Strip, what: &str, to_x: &dyn Fn(f64) -> f32, to_b: &dyn Fn(f32) -> f64) {
    let c = pal();
    let r = r.shrink2(vec2(0.0, 3.0));
    let vol = what == "volume";
    let id = nid("arrline", &format!("{what}:{}", t.id));
    let up = |v: f32| if vol { fader_pos(db(v)) } else { (v + 1.0) / 2.0 };
    let down = |p: f32| if vol { gain(fader_db(p)) } else { p * 2.0 - 1.0 };
    let place = |a: &AutoPoint| pos2(to_x(a.b), r.bottom() - up(a.v) * r.height());
    let held: Option<(usize, Vec<AutoPoint>)> = ui.data(|d| d.get_temp(id));
    let mut pts = held.as_ref().map_or_else(|| if vol { t.auto_vol.clone() } else { t.auto_pan.clone() }, |h| h.1.clone());
    let resp = ui.interact(r, id, Sense::click_and_drag());
    let g = grid(app, ui);
    let back = |q: Pos2| AutoPoint { b: snap(to_b(q.x), g), v: down(((r.bottom() - q.y) / r.height()).clamp(0.0, 1.0)) };
    let near = |pts: &[AutoPoint], q: Pos2| pts.iter().position(|a| place(a).distance(q) < 9.0);
    let send = |app: &mut App, pts: &[AutoPoint]| {
        if let Some(s) = Rc::make_mut(&mut app.ses).strip_mut(&t.id) {
            *(if vol { &mut s.auto_vol } else { &mut s.auto_pan }) = pts.to_vec();
        }
        app.post("/app/arr/auto", json!({"track": t.id, "param": what, "points": pts}));
    };
    let mouse = resp.interact_pointer_pos();
    let put = |pts: &mut Vec<AutoPoint>, a: AutoPoint| {
        let i = pts.iter().position(|x| x.b > a.b).unwrap_or(pts.len());
        pts.insert(i, a);
        i
    };
    if resp.drag_started() {
        if let Some(q) = ui.input(|i| i.pointer.press_origin()) {
            let i = near(&pts, q).unwrap_or_else(|| put(&mut pts, back(q)));
            ui.data_mut(|d| d.insert_temp(id, (i, pts.clone())));
        }
    } else if let (Some((i, _)), Some(q), true) = (&held, mouse, resp.dragged()) {
        let mut a = back(q);
        let lo = if *i > 0 { pts[i - 1].b } else { 0.0 };
        a.b = a.b.clamp(lo, pts.get(i + 1).map_or(f64::MAX, |x| x.b));
        pts[*i] = a;
        ui.data_mut(|d| d.insert_temp(id, (*i, pts.clone())));
    }
    if resp.drag_stopped() && held.is_some() {
        ui.data_mut(|d| d.remove::<(usize, Vec<AutoPoint>)>(id));
        send(app, &pts);
    } else if let Some(q) = mouse.filter(|_| resp.double_clicked()) {
        if let Some(i) = near(&pts, q) {
            pts.remove(i);
            send(app, &pts);
        }
    } else if let Some(q) = mouse.filter(|_| resp.clicked()) {
        if near(&pts, q).is_none() {
            put(&mut pts, back(q));
            send(app, &pts);
        }
    }
    let p = ui.painter();
    let col = if vol { c.yellow } else { c.teal };
    if pts.is_empty() {
        let y = r.bottom() - up(if vol { t.volume } else { t.pan }) * r.height();
        p.hline(r.x_range(), y, Stroke::new(1.5, c.s2));
    } else {
        let mut l = vec![pos2(r.left(), place(&pts[0]).y.min(r.bottom()))];
        if place(&pts[0]).x < r.left() {
            l.clear();
        }
        l.extend(pts.iter().map(place));
        l.push(pos2(l.last().unwrap().x.max(r.right()), l.last().unwrap().y));
        p.add(egui::Shape::line(l, Stroke::new(2.0, col)));
        for a in &pts {
            p.circle_filled(place(a), 4.0, col);
        }
    }
    let shown = mouse.or(resp.hover_pos()).map(|q| back(q).v);
    kit::help(&resp, || {
        let v = shown.map(|v| if vol { db_text(db(v)) } else { pan_text(v) }).unwrap_or_default();
        format!("{v}. Click to add a point, double-click to remove one.")
    });
    on_right(app, &resp, |_| {
        let (id, what) = (t.id.clone(), what.to_string());
        vec![item("Clear this line", move |a| a.post("/app/arr/auto", json!({"track": id, "param": what, "points": []}))).icon(ic::TRASH)]
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip() -> ArrClip {
        ArrClip { id: "a".into(), name: "a".into(), file: "a.wav".into(), start: 8.0, len: 8.0, offset: 1.0, gain: 1.0, looped: false, color: String::new(), mute: false }
    }

    #[test]
    fn trimming_the_front_keeps_the_sound_in_place() {
        // 120 BPM: two beats are one second.
        let n = trim(&clip(), true, 10.0, 120.0);
        assert_eq!((n.start, n.len, n.offset), (10.0, 6.0, 2.0));
        // It can't be pulled out past the beginning of the sound.
        let n = trim(&clip(), true, 0.0, 120.0);
        assert_eq!((n.start, n.len, n.offset), (6.0, 10.0, 0.0));
    }

    #[test]
    fn a_cut_leaves_no_gap() {
        let (l, r) = split(&clip(), 12.0, 120.0, "b".into()).unwrap();
        assert_eq!((l.start, l.len, r.start, r.len, r.offset), (8.0, 4.0, 12.0, 4.0, 3.0));
        assert!(split(&clip(), 8.0, 120.0, "b".into()).is_none());
        assert!(split(&clip(), 20.0, 120.0, "b".into()).is_none());
    }

    #[test]
    fn snapping_rounds_and_never_goes_before_the_start() {
        assert_eq!(snap(3.4, 1.0), 3.0);
        assert_eq!(snap(-2.0, 1.0), 0.0);
        assert_eq!(snap(3.4, 0.0), 3.4);
    }
}
