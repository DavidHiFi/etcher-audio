//! The patch bay: where every track goes, and wires straight from one device to another.

use crate::app::{nid, App, GRAPH};
use crate::browser::hit;
use crate::devices::nothing;
use crate::kit;
use crate::model::{db, db_text, fader_db, fader_pos, gain, Kind, MAIN};
use crate::overlay::{item, line, on_right, Item};
use crate::theme::{f, fb, ic, mix, pal};
use eframe::egui::{self, pos2, vec2, Align2, Color32, CursorIcon, Key, Rect, Sense, Ui, UiBuilder, WidgetInfo, Role};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::rc::Rc;

/// The row headings' width.
const SIDE: f32 = 196.0;

/// A row or column heading. Neighbours with the same `group` share one title.
#[derive(Clone, Debug, PartialEq)]
struct Head {
    id: String,
    channel: u64,
    group: String,
    label: String,
    col: Color32,
}

/// What is at one crossing.
#[derive(Clone, Copy, PartialEq, Debug)]
enum At {
    /// These two can't be joined.
    Never,
    Empty,
    /// The one place this row's sound goes.
    Out,
    Wire { gain: f32, off: bool, flip: bool },
}

enum Did {
    Click,
    Level(f32),
}

/// A sheet of crossings whose headings stay in view while it scrolls. Only what shows is
/// drawn, so hundreds of channels cost no more than a screenful.
fn sheet(app: &mut App, ui: &mut Ui, r: Rect, salt: &str, rows: &[Head], cols: &[Head], cell: egui::Vec2, at: impl Fn(&App, &Head, &Head) -> At, mut act: impl FnMut(&mut App, &Head, &Head, At, Did), menu: impl Fn(&App, &Head, &Head, At) -> Vec<Item>) {
    let c = pal();
    let grouped = cols.iter().any(|h| !h.group.is_empty());
    let two = !grouped && cols.iter().any(|h| !heading(ui.painter(), &h.label, cell.x).1.is_empty());
    let top = if grouped || two { 52.0 } else { 34.0 };
    let body = Rect::from_min_max(r.min + vec2(SIDE, top), r.max);
    let full = vec2(cols.len() as f32 * cell.x, rows.len() as f32 * cell.y);
    let mut child = ui.new_child(UiBuilder::new().max_rect(body).id_salt(("sheet", salt)));
    child.set_clip_rect(body.intersect(ui.clip_rect()));
    let mut seen = Rect::from_min_size(pos2(0.0, 0.0), body.size());
    let mut over: Option<(usize, usize)> = None;
    egui::ScrollArea::both().id_salt(salt).auto_shrink(false).show_viewport(&mut child, |ui, view| {
        seen = view;
        ui.set_min_size(full);
        let o = body.min - view.min.to_vec2();
        let first = |a: f32, s: f32| (a / s).floor().max(0.0) as usize;
        let (r0, r1) = (first(view.top(), cell.y), (first(view.bottom(), cell.y) + 1).min(rows.len()));
        let (c0, c1) = (first(view.left(), cell.x), (first(view.right(), cell.x) + 1).min(cols.len()));
        for y in r0..r1 {
            for x in c0..c1 {
                let (row, col) = (&rows[y], &cols[x]);
                let q = Rect::from_min_size(o + vec2(x as f32 * cell.x, y as f32 * cell.y), cell).shrink(2.0);
                let now = at(app, row, col);
                if now == At::Never {
                    ui.painter().line_segment([q.center() - vec2(5.0, 0.0), q.center() + vec2(5.0, 0.0)], egui::Stroke::new(2.0, c.s0));
                    continue;
                }
                let id = nid(salt, &format!("{}/{}>{}/{}", row.id, row.channel, col.id, col.channel));
                let resp = ui.interact(q, id, Sense::click_and_drag());
                if resp.hovered() || resp.has_focus() || resp.dragged() {
                    over = Some((y, x));
                }
                let rad = kit::r_ctl(q.height());
                let p = ui.painter();
                let mut label = String::new();
                match now {
                    At::Out => {
                        kit::fill(p, q, rad, mix(c.base, c.green, 0.35));
                        p.text(q.center(), Align2::CENTER_CENTER, ic::CHECK, f(17.0), c.text);
                        label = "on".into();
                    }
                    At::Wire { gain: g, off, flip } => {
                        let tone = if off { c.s2 } else { c.accent };
                        kit::fill(p, q, rad, c.crust);
                        let w = q.width() * fader_pos(db(g)).clamp(0.0, 1.0);
                        if w >= 1.0 {
                            p.with_clip_rect(q.with_max_x(q.left() + w).intersect(ui.clip_rect())).rect_filled(q, kit::cr(rad), mix(c.base, tone, if off { 0.3 } else { 0.42 }));
                        }
                        label = if off { "Off".into() } else { db_text(db(g)) };
                        let s = if flip { format!("{label} ø") } else { label.clone() };
                        if q.width() >= 44.0 {
                            kit::text(p, q.shrink2(vec2(4.0, 0.0)), Align2::CENTER_CENTER, &s, f(12.0), c.text);
                        } else {
                            p.text(q.center(), Align2::CENTER_CENTER, if off { ic::MUTE } else { ic::CHECK }, f(12.0), c.text);
                        }
                    }
                    _ => {
                        kit::fill(p, q, rad, c.base);
                    }
                }
                // Where the sound goes is edged, so it reads at a glance.
                kit::edge_for(ui, q, rad, &resp, (now == At::Out).then_some(c.green));
                let resp = resp.on_hover_cursor(if matches!(now, At::Wire { .. }) { CursorIcon::ResizeVertical } else { CursorIcon::PointingHand });
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{} to {}: {}", full_name(row), full_name(col), if label.is_empty() { "not joined" } else { &label })));
                kit::help(&resp, || {
                    let s = format!("{}  to  {}", full_name(row), full_name(col));
                    match now {
                        At::Wire { .. } => format!("{s}: {label}. Click to unjoin, drag up or down for the level, right-click for more."),
                        At::Out => format!("{s}. This is where it plays. Click to stop it going there."),
                        _ => format!("{s}. Click to join them."),
                    }
                });
                if resp.clicked() || (resp.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space)) && !resp.clicked()) {
                    act(app, row, col, now, Did::Click);
                } else if let At::Wire { gain: g, .. } = now {
                    let d = -resp.drag_delta().y * if ui.input(|i| i.modifiers.shift) { 0.0008 } else { 0.005 };
                    if resp.dragged() && d != 0.0 {
                        act(app, row, col, now, Did::Level(gain(fader_db((fader_pos(db(g)) + d).clamp(0.02, 1.0)))));
                    }
                }
                on_right(app, &resp, |a| menu(a, row, col, now));
            }
        }
    });

    // Headings, moved by the same amount as the sheet.
    let p = ui.painter().with_clip_rect(Rect::from_min_max(pos2(body.left(), r.top()), pos2(body.right(), body.top())).intersect(ui.clip_rect()));
    let mut x = 0;
    while x < cols.len() {
        let mut n = 1;
        while grouped && x + n < cols.len() && cols[x + n].group == cols[x].group {
            n += 1;
        }
        let left = body.left() + x as f32 * cell.x - seen.left();
        let wide = Rect::from_min_size(pos2(left, r.top()), vec2(n as f32 * cell.x, 22.0));
        if wide.right() > body.left() && wide.left() < body.right() {
            if grouped {
                // The title follows the part of its group that is in view.
                let t = wide.with_min_x(wide.left().max(body.left())).with_max_x(wide.right().min(body.right()));
                kit::text(&p, t.shrink2(vec2(6.0, 0.0)), Align2::LEFT_CENTER, &cols[x].group, fb(12.0), cols[x].col);
                p.vline(wide.left(), r.top() + 2.0..=body.top(), egui::Stroke::new(2.0, c.s0));
            }
            for (i, h) in cols[x..x + n].iter().enumerate() {
                let q = Rect::from_min_size(pos2(left + i as f32 * cell.x, body.top() - 30.0), vec2(cell.x, 26.0));
                if q.right() < body.left() || q.left() > body.right() {
                    continue;
                }
                let lit = over.is_some_and(|o| o.1 == x + i);
                let (name, more) = if two { heading(&p, &h.label, cell.x) } else { (h.label.as_str(), "") };
                let q = if two { q.translate(vec2(0.0, if more.is_empty() { -9.0 } else { -18.0 })) } else { q };
                if two && !more.is_empty() {
                    kit::text(&p, q.translate(vec2(0.0, 18.0)).shrink2(vec2(4.0, 0.0)), Align2::CENTER_CENTER, more, f(11.0), c.dim);
                }
                kit::text(&p, q.shrink2(vec2(4.0, 0.0)), Align2::CENTER_CENTER, name, if lit { fb(12.0) } else { f(12.0) }, if lit { c.accent } else if grouped { c.dim } else { h.col });
            }
        }
        x += n;
    }
    kit::fade(ui.painter(), r.with_min_x(body.left()), false, seen.right() < full.x - 1.0, c.base);
    let p = ui.painter().with_clip_rect(Rect::from_min_max(pos2(r.left(), body.top()), pos2(body.left(), r.bottom())).intersect(ui.clip_rect()));
    for (i, h) in rows.iter().enumerate() {
        let q = Rect::from_min_size(pos2(r.left(), body.top() + i as f32 * cell.y - seen.top()), vec2(SIDE - 8.0, cell.y));
        if q.bottom() < body.top() || q.top() > r.bottom() {
            continue;
        }
        let lit = over.is_some_and(|o| o.0 == i);
        let tone = if lit { c.accent } else { c.text };
        p.circle_filled(pos2(q.left() + 8.0, q.center().y), 4.0, h.col);
        let q = q.with_min_x(q.left() + 20.0);
        if h.group.is_empty() {
            kit::text(&p, q, Align2::LEFT_CENTER, &h.label, if lit { fb(13.0) } else { f(13.0) }, tone);
        } else {
            let n = q.with_min_x(q.right() - 30.0);
            kit::text(&p, n, Align2::RIGHT_CENTER, &h.label, fb(12.0), tone);
            kit::text(&p, q.with_max_x(n.left() - 6.0), Align2::LEFT_CENTER, &h.group, f(12.0), if lit { c.text } else { c.dim });
        }
    }
}

/// A name over two lines: "Speakers (Realtek)" as its two parts, anything else at the space
/// that makes the longer line shortest.
fn split_name(s: &str) -> (&str, &str) {
    if let Some(parts) = s.strip_suffix(')').and_then(|t| t.split_once(" (")) {
        return parts;
    }
    s.match_indices(' ').map(|(i, _)| (&s[..i], &s[i + 1..])).min_by_key(|(a, b)| a.chars().count().max(b.chars().count())).unwrap_or((s, ""))
}

/// The lines a column's heading takes: two only for a device's two part name, or a name too
/// long for the column.
fn heading<'a>(p: &egui::Painter, s: &'a str, column: f32) -> (&'a str, &'a str) {
    if s.ends_with(')') && s.contains(" (") || kit::width(p, s, fb(12.0)) > column - 8.0 {
        split_name(s)
    } else {
        (s, "")
    }
}

/// Columns share the room, and are never narrower than their headings need.
fn column(need: f32, room: f32, n: usize) -> f32 {
    let least = need.ceil().clamp(72.0, 168.0);
    (room / n.max(1) as f32).floor().clamp(least, least.max(132.0))
}

fn full_name(h: &Head) -> String {
    if h.group.is_empty() { h.label.clone() } else { format!("{} {}", h.group, h.label) }
}

pub fn show(app: &mut App, ui: &mut Ui, r: Rect) {
    kit::card(ui.painter(), r);
    let r = r.shrink(12.0);
    let id = nid("patch", "tab");
    let tab = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let (x, hit) = kit::tabs(ui, r.min, 30.0, id.with("tabs"), &[("tracks", "Tracks"), ("wires", "Direct wires")], if tab { "wires" } else { "tracks" });
    if let Some(k) = hit {
        ui.data_mut(|d| d.insert_temp(id, k == "wires"));
    }
    let top = Rect::from_min_max(pos2(x + 16.0, r.top()), pos2(r.right(), r.top() + 30.0));
    let body = r.with_min_y(r.top() + 42.0);
    if tab { wires(app, ui, top, body) } else { tracks(app, ui, top, body) }
}

// ---- tracks ----

fn track_cell(app: &App, from: &str, to: &str) -> At {
    let (Some(s), Some(kind)) = (app.ses.strip(from), app.ses.kind(from)) else { return At::Never };
    if app.ses.kind(to) == Some(Kind::Return) {
        if kind == Kind::Main || from == to {
            return At::Never;
        }
        return s.sends.get(to).map_or(At::Empty, |x| At::Wire { gain: x.level, off: x.off, flip: false });
    }
    if kind == Kind::Main {
        return if to == MAIN { At::Never } else if to.strip_prefix("device:") == Some(s.to.as_str()) { At::Out } else { At::Empty };
    }
    let now = if s.to.is_empty() { MAIN } else { s.to.as_str() };
    if now == to { At::Out } else { At::Empty }
}

fn tracks(app: &mut App, ui: &mut Ui, top: Rect, r: Rect) {
    let c = pal();
    let s = app.ses.clone();
    let find_id = nid("patch", "find");
    let mut find: String = ui.data(|d| d.get_temp(find_id)).unwrap_or_default();
    let fr = top.with_min_x(top.right() - 240.0_f32.min(top.width()));
    kit::field(ui, fr, find_id.with("box"), &mut find, "Search tracks and outputs");
    ui.data_mut(|d| d.insert_temp(find_id, find.clone()));
    let head = |id: &str, label: &str, col| Head { id: id.into(), channel: 0, group: String::new(), label: label.into(), col };
    let mut rows: Vec<Head> = s.order().iter().filter_map(|id| s.strip(id)).map(|t| head(&t.id, &t.name, crate::session::strip_colour(t))).collect();
    if !rows.iter().any(|h| h.id == MAIN) {
        rows.push(head(MAIN, "Main", c.lavender));
    }
    let mut cols = vec![head(MAIN, "Main", c.lavender)];
    cols.extend(s.returns.iter().map(|t| head(&t.id, &t.name, crate::session::strip_colour(t))));
    for p in &app.devices.paths.outputs {
        let k = if p.count > 1 { format!("{}/{}", p.first, p.first + 1) } else { p.first.to_string() };
        cols.push(head(&format!("device:asio:{} {k}", app.devices.asio_device), &p.name, c.teal));
    }
    cols.extend(crate::session::windows(app, "render").map(|d| head(&format!("device:{}", d.name), &d.name, c.sky)));
    // An output that is unplugged still shows, so nothing seems to go nowhere.
    for t in s.order().iter().filter_map(|id| s.strip(id)).chain(s.strip(MAIN)) {
        let to = if t.id == MAIN && !t.to.is_empty() && t.to != "default" { format!("device:{}", t.to) } else { t.to.clone() };
        if let Some(n) = to.strip_prefix("device:").filter(|_| !cols.iter().any(|h| h.id == to)) {
            let h = head(&to, &crate::session::to_text(app, Kind::Return, &format!("device:{n}")), c.peach);
            cols.push(h);
        }
    }
    if !find.trim().is_empty() {
        let (a, b): (Vec<Head>, Vec<Head>) = (rows.iter().filter(|h| hit(&find, &h.label)).cloned().collect(), cols.iter().filter(|h| hit(&find, &h.label)).cloned().collect());
        match (a.is_empty(), b.is_empty()) {
            (true, true) => return nothing(ui, r, ic::SEARCH, "Nothing here has that name."),
            (true, false) => cols = b,
            (false, true) => rows = a,
            _ => {
                rows = a;
                cols = b;
            }
        }
    }
    let need = cols.iter().map(|h| { let (a, b) = split_name(&h.label); kit::width(ui.painter(), a, fb(12.0)).max(kit::width(ui.painter(), b, fb(12.0))) }).fold(0.0, f32::max) + 9.0;
    let wide = column(need, r.width() - SIDE - 12.0, cols.len());
    sheet(app, ui, r, "tracks", &rows, &cols, vec2(wide, 34.0), |a, x, y| track_cell(a, &x.id, &y.id), join, |a, x, y, now| {
        let (from, to) = (x.id.clone(), y.id.clone());
        let mut v = vec![];
        if let At::Wire { off, .. } = now {
            let pre = a.ses.strip(&from).and_then(|s| s.sends.get(&to)).is_some_and(|s| s.pre);
            let k = (from.clone(), to.clone());
            v.push(item("Usual level", move |a| a.set_send(&k.0, &k.1, Some(0.0))).icon(ic::REFRESH));
            let k = (from.clone(), to.clone());
            v.push(item("Turned off", move |a| a.send_flag(&k.0, &k.1, None, Some(!off))).tick(off));
            let k = (from.clone(), to.clone());
            v.push(item("Ignore the track's fader", move |a| a.send_flag(&k.0, &k.1, Some(!pre), None)).tick(pre));
            v.push(line());
        }
        let (x, y) = (x.clone(), y.clone());
        v.push(item(if matches!(now, At::Empty) { "Join them" } else { "Unjoin them" }, move |a| join(a, &x, &y, now, Did::Click)).icon(if matches!(now, At::Empty) { ic::PLUS } else { ic::CLOSE }));
        v
    });
}

fn join(a: &mut App, x: &Head, y: &Head, now: At, did: Did) {
    let main = x.id == MAIN;
    match (did, now) {
        (Did::Level(g), _) => a.set_send(&x.id, &y.id, Some(db(g))),
        (Did::Click, At::Wire { .. }) => a.set_send(&x.id, &y.id, None),
        (Did::Click, At::Out) => a.set_strip(&x.id, json!({ "to": if main { "" } else { "none" } })),
        (Did::Click, _) if a.ses.kind(&y.id) == Some(Kind::Return) => a.set_send(&x.id, &y.id, Some(0.0)),
        (Did::Click, _) => {
            let to = if main { y.id.strip_prefix("device:").unwrap_or("") } else { &y.id };
            a.set_strip(&x.id, json!({ "to": to }));
        }
    }
}

// ---- wires ----

type Key4 = (String, u64, String, u64);

fn points(g: &Value) -> HashMap<Key4, (f32, bool, bool)> {
    let t = |v: &Value| v.as_str().unwrap_or("").to_string();
    g["crosspoints"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let k = (t(&p["from"]), p["from_channel"].as_u64().unwrap_or(1), t(&p["to"]), p["to_channel"].as_u64().unwrap_or(1));
            (k, (p["gain"].as_f64().unwrap_or(1.0) as f32, p["muted"].as_bool() == Some(true), p["phase_invert"].as_bool() == Some(true)))
        })
        .collect()
}

/// Changes one crossing here at once, then tells the engine.
fn wire(a: &mut App, x: &Head, y: &Head, change: Value) {
    let mut d = a.doc(GRAPH);
    let g = Rc::make_mut(&mut d);
    let same = |p: &Value| p["from"] == json!(x.id) && p["from_channel"] == json!(x.channel) && p["to"] == json!(y.id) && p["to_channel"] == json!(y.channel);
    let Some(list) = g["crosspoints"].as_array_mut() else { return a.toast("The wires have not loaded yet", true) };
    if change["clear"] == json!(true) {
        list.retain(|p| !same(p));
    } else {
        if !list.iter().any(&same) {
            list.push(json!({ "from": x.id, "from_channel": x.channel, "to": y.id, "to_channel": y.channel, "gain": 1.0, "muted": false, "phase_invert": false }));
        }
        let p = list.iter_mut().find(|p| same(p)).unwrap();
        for (k, v) in change.as_object().into_iter().flatten() {
            p[k] = v.clone();
        }
    }
    a.docs.insert(GRAPH.into(), d);
    let mut b = json!({ "from": x.id, "from_channel": x.channel, "to": y.id, "to_channel": y.channel, "clear": false });
    for (k, v) in change.as_object().into_iter().flatten() {
        b[k] = v.clone();
    }
    let key = format!("{}/{}>{}/{}", x.id, x.channel, y.id, y.channel);
    a.client.post_latest("/app/graph/point", &key, b);
}

fn heads(g: &Value, side: &str, col: Color32) -> Vec<Head> {
    let mut v = vec![];
    for d in g[side].as_array().into_iter().flatten() {
        let name = d["name"].as_str().unwrap_or("Device");
        for n in 1..=d["channels"].as_u64().unwrap_or(2).min(256) {
            v.push(Head { id: d["id"].as_str().unwrap_or("").into(), channel: n, group: name.into(), label: n.to_string(), col });
        }
    }
    v
}

fn wires(app: &mut App, ui: &mut Ui, top: Rect, r: Rect) {
    app.need(GRAPH);
    let c = pal();
    let g = app.doc(GRAPH);
    let (find_id, only_id) = (nid("wires", "find"), nid("wires", "only"));
    let mut find: String = ui.data(|d| d.get_temp(find_id)).unwrap_or_default();
    let mut only = ui.data(|d| d.get_temp::<bool>(only_id)).unwrap_or(false);
    let fr = top.with_min_x(top.right() - 220.0_f32.min(top.width()));
    kit::field(ui, fr, find_id.with("box"), &mut find, "Search devices");
    let or = Rect::from_min_max(pos2(fr.left() - 118.0, top.top()), pos2(fr.left() - 8.0, top.bottom()));
    if or.left() > top.left() {
        let resp = kit::btn("Joined only").lit(only, c.accent).show(ui, or, only_id.with("b"));
        kit::help(&resp, || "Shows only the channels that have a wire.".into());
        only ^= resp.clicked();
    }
    ui.data_mut(|d| {
        d.insert_temp(find_id, find.clone());
        d.insert_temp(only_id, only);
    });
    if g["inputs"].is_null() {
        return nothing(ui, r, ic::REFRESH, "Getting your devices...");
    }
    let map = Rc::new(points(&g));
    let (mut rows, mut cols) = (heads(&g, "inputs", c.green), heads(&g, "outputs", c.sky));
    if only {
        rows.retain(|h| map.keys().any(|k| k.0 == h.id && k.1 == h.channel));
        cols.retain(|h| map.keys().any(|k| k.2 == h.id && k.3 == h.channel));
    }
    if !find.trim().is_empty() {
        let (a, b) = (rows.iter().any(|h| hit(&find, &h.group)), cols.iter().any(|h| hit(&find, &h.group)));
        if a || !b {
            rows.retain(|h| hit(&find, &h.group));
        }
        if b || !a {
            cols.retain(|h| hit(&find, &h.group));
        }
    }
    if rows.is_empty() || cols.is_empty() {
        return nothing(ui, r, ic::DEVICE, if only { "No wires yet. Turn off Joined only to add one." } else { "No device matches." });
    }
    let look = map.clone();
    sheet(app, ui, r, "wires", &rows, &cols, vec2(58.0, 30.0), move |_, x, y| {
        look.get(&(x.id.clone(), x.channel, y.id.clone(), y.channel)).map_or(At::Empty, |w| At::Wire { gain: w.0, off: w.1, flip: w.2 })
    }, touch, |_, x, y, now| {
        let act = |label: &str, change: Value| {
            let (x, y) = (x.clone(), y.clone());
            item(label, move |a| wire(a, &x, &y, change.clone()))
        };
        match now {
            At::Wire { off, flip, .. } => vec![
                act("Usual level", json!({ "gain": 1.0 })).icon(ic::REFRESH),
                act("Turned off", json!({ "muted": !off })).tick(off),
                act("Flip the wave", json!({ "phase_invert": !flip })).tick(flip),
                line(),
                act("Unjoin them", json!({ "clear": true })).icon(ic::CLOSE),
            ],
            _ => vec![act("Join them", json!({ "gain": 1.0 })).icon(ic::PLUS)],
        }
    });
}

fn touch(a: &mut App, x: &Head, y: &Head, now: At, did: Did) {
    match (did, now) {
        (Did::Level(g), _) => wire(a, x, y, json!({ "gain": g })),
        (Did::Click, At::Wire { .. }) => wire(a, x, y, json!({ "clear": true })),
        _ => wire(a, x, y, json!({ "gain": 1.0 })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_track_has_one_output_and_many_sends() {
        let (app, _) = App::demo();
        let s = app.ses.clone();
        let t = &s.tracks[0];
        let ret = &s.returns[0].id;
        assert_eq!(track_cell(&app, ret, ret), At::Never);
        assert_eq!(track_cell(&app, MAIN, ret), At::Never);
        assert_eq!(matches!(track_cell(&app, &t.id, ret), At::Wire { .. }), t.sends.contains_key(ret));
        let to = if t.to.is_empty() { MAIN } else { &t.to };
        assert_eq!(track_cell(&app, &t.id, to), At::Out);
    }

    #[test]
    fn columns_share_the_room_and_long_names_take_two_lines() {
        assert_eq!(column(60.0, 934.0, 7), 132.0);
        assert_eq!(column(80.0, 740.0, 7), 105.0);
        assert!(column(80.0, 934.0, 7) * 7.0 <= 934.0);
        // Too many to fit: each keeps what its heading needs, and the sheet scrolls.
        assert_eq!(column(110.0, 500.0, 9), 110.0);
        assert_eq!(split_name("Speakers (Realtek)"), ("Speakers", "Realtek"));
        assert_eq!(split_name("OBS Desktop Capture"), ("OBS Desktop", "Capture"));
        assert_eq!(split_name("Main"), ("Main", ""));
    }

    #[test]
    fn channels_become_headings() {
        let v = heads(&json!({ "inputs": [{ "id": "a", "name": "Mic", "channels": 2 }] }), "inputs", Color32::RED);
        assert_eq!(v.iter().map(full_name).collect::<Vec<_>>(), ["Mic 1", "Mic 2"]);
    }
}
