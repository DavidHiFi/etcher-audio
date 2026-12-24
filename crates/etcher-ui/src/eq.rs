//! EQ Eight and EQ Hundred: the curve, with a dot to drag for each band, and the chosen band's controls.

use crate::app::{nid, App, At};
use crate::devices::{control_as, from01, param_menu, shown, to01, CELL};
use crate::kit;
use crate::measure::{frame, marks, step_key};
use crate::model::{EffectKind, Param, Step};
use crate::overlay::{item, line, more, on_right, scroll, Item, Menu};
use crate::theme::{f, ic, mix, pal};
use eframe::egui::{self, pos2, vec2, Align2, CursorIcon, Key, Mesh, Pos2, Rect, Sense, Shape, Stroke, Ui};
use etcher_fx::eq::{total, Band, Curve};
use etcher_fx::eq100;
use etcher_fx::measure::{hz_at, x_of};

/// EQ Eight has a button for each of its bands.
const EIGHT: usize = 8;
/// The picture reaches this far up and down, in dB.
const VIEW: f32 = 18.0;
const PICTURE: f32 = 420.0;
const PICKS: f32 = 32.0;
const DOT: f32 = 9.0;
/// Dots closer together than this shrink to plain points, so none hides another.
const CROWDED: f32 = DOT * 2.0 + 3.0;
/// The curve only differs at other rates in the last few pixels on the right.
const RATE: f32 = 48_000.0;

/// Enough columns that every control shows without scrolling, if any number does.
fn columns(h: f32) -> usize {
    if h + 1.0 >= PICKS + 3.0 * CELL.y { 3 } else { 5 }
}

pub fn width(h: f32) -> f32 {
    PICTURE + 8.0 + columns(h) as f32 * CELL.x + 16.0
}

pub fn is(kind: &str) -> bool {
    kind == "eq8" || kind == eq100::KIND
}

fn count(k: &EffectKind) -> usize {
    if k.id == eq100::KIND { eq100::BANDS } else { EIGHT }
}

/// One of a band's settings. Looks near where it should be first: there can be 601 of them.
fn param<'a>(k: &'a EffectKind, n: usize, what: &str) -> Option<&'a Param> {
    let id = format!("b{n}{what}");
    let near = ((n - 1) * (k.params.len() / count(k))).min(k.params.len());
    k.params[near..].iter().take(eq100::EACH).find(|p| p.id == id).or_else(|| k.params.iter().find(|p| p.id == id))
}

fn value(s: &Step, p: Option<&Param>) -> f32 {
    p.map_or(0.0, |p| s.params.get(&p.id).copied().unwrap_or(p.def))
}

fn is_on(k: &EffectKind, s: &Step, n: usize) -> bool {
    value(s, param(k, n, "on")) >= 0.5
}

fn band(k: &EffectKind, s: &Step, n: usize) -> Band {
    let v = |what: &str| value(s, param(k, n, what));
    Band { shape: v("type").round().max(0.0) as u32, hz: v("freq"), gain: v("gain"), q: v("q") }
}

/// Whether a setting is worth offering in a list: EQ Hundred leaves out the bands that are off.
pub fn in_use(k: &EffectKind, s: &Step, id: &str) -> bool {
    let digits: String = id.strip_prefix('b').unwrap_or("").chars().take_while(char::is_ascii_digit).collect();
    k.id != eq100::KIND || digits.parse().map_or(true, |n| is_on(k, s, n))
}

/// The bands that are on, lowest pitch first.
fn by_pitch(k: &EffectKind, s: &Step) -> Vec<(usize, Band)> {
    let mut v: Vec<(usize, Band)> = (1..=count(k)).filter(|&n| is_on(k, s, n)).map(|n| (n, band(k, s, n))).collect();
    v.sort_by(|a, b| a.1.hz.total_cmp(&b.1.hz));
    v
}

/// Switches on the first free band as a plain bell. `None` when all are in use.
fn add(app: &mut App, at: &At, s: &Step, k: &EffectKind, x: f32, db: f32) -> Option<usize> {
    let n = (1..=count(k)).find(|&n| !is_on(k, s, n))?;
    let (hz, gain) = (param(k, n, "freq")?, param(k, n, "gain")?);
    let unit = gain.step.max(0.01);
    let want = [("type", 3.0), ("freq", from01(hz, x.clamp(0.0, 1.0))), ("gain", ((db / unit).round() * unit).clamp(gain.min, gain.max)), ("on", 1.0)];
    for (what, v) in want {
        app.set_param(at, &format!("b{n}{what}"), v);
    }
    // What an old band left behind would surprise in a new one.
    for p in ["q", "route"].iter().filter_map(|w| param(k, n, w)).filter(|p| value(s, Some(p)) != p.def) {
        app.set_param(at, &p.id, p.def);
    }
    Some(n)
}

/// The middle of the widest stretch of pitch with no band in it, 0 to 1.
fn gap(k: &EffectKind, s: &Step) -> f32 {
    let mut at: Vec<f32> = by_pitch(k, s).iter().map(|b| x_of(0, b.1.hz).clamp(0.0, 1.0)).collect();
    at.insert(0, 0.0);
    at.push(1.0);
    let wide = at.windows(2).fold((0.0, 1.0), |best, w| if w[1] - w[0] > best.1 - best.0 + 1e-4 || best == (0.0, 1.0) { (w[0], w[1]) } else { best });
    (wide.0 + wide.1) / 2.0
}

/// How high a band's dot sits. Cuts and notches have no gain, so theirs shows sharpness.
fn height(b: &Band) -> f32 {
    if b.has_gain() { b.gain } else { 20.0 * b.q.max(0.01).log10() }
}

fn chosen_key(at: &At) -> egui::Id {
    nid("eq-band", &App::fold_key(at))
}

pub fn show(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step) {
    let fx = app.fx.clone();
    let Some(k) = fx.kinds.iter().find(|k| k.id == s.kind) else { return };
    if let Some((_, n)) = app.band.take_if(|b| b.0 == App::fold_key(at)) {
        ui.data_mut(|d| d.insert_temp(chosen_key(at), n));
    }
    let first = (1..=count(k)).find(|&n| is_on(k, s, n)).unwrap_or(1);
    let now = ui.data(|d| d.get_temp::<usize>(chosen_key(at))).unwrap_or(first).clamp(1, count(k));
    let side = columns(r.height()) as f32 * CELL.x;
    let (pic, rest) = if r.width() >= side + 8.0 + 180.0 {
        let x = r.right() - side;
        (r.with_max_x(x - 8.0), r.with_min_x(x))
    } else {
        let y = r.top() + (r.height() * 0.45).round();
        (r.with_max_y(y - 4.0), r.with_min_y(y + 4.0))
    };
    picture(app, ui, pic, at, s, k, now);
    controls(app, ui, rest, at, s, k, now);
}

/// What the pointer has asked for so far, kept unrounded so slow drags still add up.
#[derive(Clone, Copy)]
struct Held {
    x: f32,
    db: f32,
    sharp: f32,
}

/// The quietest sound drawn behind the curve; the top of the picture is 0 dB.
const QUIET: f32 = -78.0;

/// How far up a level reaches, 0 to 1. Music gets quieter towards the top notes, so it is
/// tilted 3 dB an octave around 1 kHz and an even mix looks level.
fn reach(db: f32, hz: f32) -> f32 {
    ((db + 3.0 * (hz / 1000.0).log2() - QUIET) / -QUIET).clamp(0.0, 1.0)
}

/// The sound coming out of the EQ, as a soft shape behind everything else.
fn behind(p: &egui::Painter, area: Rect, curve: &[f32]) {
    let c = pal();
    if curve.len() < 2 {
        return;
    }
    let col = mix(c.crust, c.s2, 0.45);
    let mut m = Mesh::default();
    for (i, &db) in curve.iter().enumerate() {
        let t = i as f32 / (curve.len() - 1) as f32;
        let x = area.left() + area.width() * t;
        m.colored_vertex(pos2(x, area.bottom() - area.height() * reach(db, hz_at(0, t))), col);
        m.colored_vertex(pos2(x, area.bottom()), col);
        if i > 0 {
            let k = i as u32 * 2;
            m.add_triangle(k - 2, k - 1, k);
            m.add_triangle(k - 1, k, k + 1);
        }
    }
    p.add(Shape::mesh(m));
}

fn picture(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step, k: &EffectKind, now: usize) {
    let c = pal();
    frame(ui, r);
    if r.width() < 60.0 || r.height() < 40.0 {
        return;
    }
    let area = Rect::from_min_max(r.min + vec2(12.0, 8.0), r.max - vec2(12.0, 20.0));
    let p = ui.painter().with_clip_rect(r.shrink(2.0).intersect(ui.clip_rect()));
    let x = |hz: f32| area.left() + area.width() * x_of(0, hz).clamp(0.0, 1.0);
    let y = |db: f32| area.center().y - area.height() / 2.0 * (db / VIEW).clamp(-1.2, 1.2);
    let faint = Stroke::new(1.0, mix(c.crust, c.s1, 0.6));
    if app.saved.show.eq && s.on {
        if let Some(shot) = app.shots.get(&(at.0.clone(), step_key(&at.1, s))) {
            behind(&p, area, &shot.curve);
        }
    }
    let mut free = r.left() + 6.0;
    for (hz, name) in marks(0) {
        let at = x(hz).round() + 0.5;
        p.vline(at, area.y_range(), faint);
        let w = kit::width(&p, &name, f(10.0));
        if at - w / 2.0 >= free && at + w / 2.0 < r.right() - 6.0 {
            p.text(pos2(at, r.bottom() - 11.0), Align2::CENTER_CENTER, &name, f(10.0), c.dim);
            free = at + w / 2.0 + 6.0;
        }
    }
    for db in [-12.0, 0.0, 12.0f32] {
        p.hline(area.x_range(), y(db).round() + 0.5, if db == 0.0 { Stroke::new(1.0, c.s1) } else { faint });
        p.text(pos2(area.left() - 4.0, y(db) - 7.0), Align2::LEFT_CENTER, if db == 0.0 { "0 dB".into() } else { format!("{db:+.0}") }, f(10.0), c.dim);
    }

    let on: Vec<bool> = (1..=count(k)).map(|n| is_on(k, s, n)).collect();
    let curves: Vec<Curve> = (1..=count(k)).filter(|&n| on[n - 1]).map(|n| Curve::new(&band(k, s, n), RATE)).collect();
    let steps = (area.width() / 2.5).ceil().max(2.0) as usize;
    let places: Vec<(f32, f32)> = (0..=steps).map(|i| i as f32 / steps as f32).map(|t| (area.left() + area.width() * t, hz_at(0, t))).collect();
    let trace = |of: &dyn Fn(f32) -> f32| -> Vec<Pos2> { places.iter().map(|&(px, hz)| pos2(px, y(of(hz)))).collect() };
    let sum = trace(&|hz| total(&curves, hz));
    let col = if s.on { c.blue } else { c.dim };
    let mut under = Mesh::default();
    for q in &sum {
        under.colored_vertex(*q, col.gamma_multiply(0.18));
        under.colored_vertex(pos2(q.x, y(0.0)), col.gamma_multiply(0.18));
    }
    for i in 0..steps as u32 {
        under.add_triangle(i * 2, i * 2 + 1, i * 2 + 2);
        under.add_triangle(i * 2 + 1, i * 2 + 2, i * 2 + 3);
    }
    p.add(Shape::mesh(under));
    if on[now - 1] && curves.len() > 1 {
        let one = Curve::new(&band(k, s, now), RATE);
        p.add(Shape::line(trace(&|hz| one.db(hz)), Stroke::new(1.0, c.mauve.gamma_multiply(0.7))));
    }
    p.add(Shape::line(sum, Stroke::new(2.0, col)));

    let id = nid("eq", &App::fold_key(at));
    let part = |n: usize, what: &str| param(k, n, what);
    // Behind the dots, so a dot always gets the press first.
    let back = ui.interact(r, id.with("back"), Sense::click());
    kit::help(&back, || if on.contains(&false) { "Double-click to add a band here.".into() } else { format!("All {} bands are on. Drag a dot to shape the sound.", on.len()) });
    if let Some(to) = back.interact_pointer_pos().filter(|_| back.double_clicked()) {
        let db = (area.center().y - to.y) / (area.height() / 2.0) * VIEW;
        if let Some(n) = add(app, at, s, k, (to.x - area.left()) / area.width(), db) {
            ui.data_mut(|d| d.insert_temp(chosen_key(at), n));
        }
    }
    // The chosen band goes last: on top when two dots share a place.
    let order: Vec<usize> = (1..=count(k)).filter(|&n| n != now && on[n - 1]).chain([now]).collect();
    let mids: Vec<Pos2> = order
        .iter()
        .map(|&n| {
            let b = band(k, s, n);
            pos2(x(b.hz), y(height(&b)).clamp(area.top(), area.bottom()))
        })
        .collect();
    let mut tags = vec![];
    for (i, &n) in order.iter().enumerate() {
        let (on, b) = (on[n - 1], band(k, s, n));
        let (Some(hz), Some(gain), Some(q)) = (part(n, "freq"), part(n, "gain"), part(n, "q")) else { continue };
        let mid = mids[i];
        let near = mids.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, o)| o.distance(mid)).fold(f32::INFINITY, f32::min);
        let crowded = near < CROWDED;
        // Each dot keeps its own ground, so a press never lands on its neighbour.
        let hit = ui.interact(Rect::from_center_size(mid, egui::Vec2::splat(near.clamp(8.0, 24.0))), id.with(n), Sense::click_and_drag()).on_hover_cursor(CursorIcon::Grab);
        hit.widget_info(|| egui::WidgetInfo::slider(true, b.hz as f64, format!("Band {n} dot")));
        if hit.is_pointer_button_down_on() || hit.gained_focus() {
            ui.data_mut(|d| d.insert_temp(chosen_key(at), n));
        }
        let hot = hit.hovered() || hit.dragged() || hit.has_focus();
        let ring = if hot { c.text } else if n == now { c.mauve } else { c.blue };
        let ring = if on && s.on { ring } else { mix(ring, c.crust, 0.5) };
        let ink = if on { c.text } else { c.dim };
        if crowded {
            p.circle(mid, (near / 2.0 - 1.0).clamp(3.0, 6.0), if n == now { ring } else { c.crust }, Stroke::new(2.0, ring));
            if hot || n == now {
                tags.push((mid, n, ring, ink));
            }
        } else {
            p.circle(mid, DOT, c.crust, Stroke::new(2.0, ring));
            p.text(mid, Align2::CENTER_CENTER, n.to_string(), f(if n < 10 { 11.0 } else if n < 100 { 10.0 } else { 8.0 }), ink);
        }

        let start = Held { x: to01(hz, b.hz), db: height(&b), sharp: to01(q, b.q) };
        let mut want = None;
        if hit.double_clicked() {
            app.set_param(at, &format!("b{n}on"), if on { 0.0 } else { 1.0 });
        } else if hit.dragged() {
            let key = id.with((n, "held"));
            let (mods, from) = ui.input(|i| (i.modifiers, i.pointer.press_origin().zip(i.pointer.interact_pos())));
            let (mut h, by) = if hit.drag_started() {
                (start, from.map_or(egui::Vec2::ZERO, |(a, b)| b - a))
            } else {
                (ui.data(|d| d.get_temp(key)).unwrap_or(start), hit.drag_delta())
            };
            let by = if mods.shift { by * 0.15 } else { by };
            h.x = (h.x + by.x / area.width()).clamp(0.0, 1.0);
            if mods.alt {
                h.sharp = (h.sharp - by.y / area.height()).clamp(0.0, 1.0);
            } else {
                h.db -= by.y / (area.height() / 2.0) * VIEW;
            }
            ui.data_mut(|d| d.insert_temp(key, h));
            want = Some((h, mods.alt));
        } else {
            let wheel = if hit.hovered() { ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y)) } else { 0.0 };
            let (across, up) = arrows(ui, &hit);
            if wheel != 0.0 {
                want = Some((Held { sharp: (start.sharp + wheel / 600.0).clamp(0.0, 1.0), ..start }, true));
            } else if across != 0.0 || up != 0.0 {
                want = Some((Held { x: (start.x + across * 0.01).clamp(0.0, 1.0), db: start.db + up * 0.5, ..start }, false));
            }
        }
        if let Some((h, sharpen)) = want {
            let mut set = |p: &Param, old: f32, new: f32| {
                let new = if p.step > 0.0 { (new / p.step).round() * p.step } else { new }.clamp(p.min, p.max);
                if (new - old).abs() > p.step * 0.5 {
                    app.set_param(at, &p.id, new);
                }
            };
            if h.x != start.x {
                set(hz, b.hz, from01(hz, h.x));
            }
            if sharpen {
                set(q, b.q, from01(q, h.sharp));
            } else if h.db != start.db {
                if b.has_gain() { set(gain, b.gain, h.db) } else { set(q, b.q, 10f32.powf(h.db / 20.0)) }
            }
        }
        kit::help(&hit, || {
            let level = if b.has_gain() { format!(", {}", shown(gain, b.gain)) } else { String::new() };
            let extra = if b.has_gain() { " Hold Alt or use the wheel for sharpness." } else { "" };
            format!("Band {n}: {}{level}, sharpness {:.2}. Drag it, or double-click to turn it {}.{extra}", shown(hz, b.hz), b.q, if on { "off" } else { "on" })
        });
        on_right(app, &hit, |a| menu(a, at, s, k, n));
    }
    // Numbers of crowded dots go beside them, over everything else.
    for (mid, n, ring, ink) in tags {
        let up = if mid.y - 28.0 < r.top() { 18.0 } else { -18.0 };
        let half = vec2(kit::width(&p, &n.to_string(), f(11.0)) / 2.0 + 6.0, 9.0);
        let mid = pos2(mid.x.clamp(r.left() + half.x + 3.0, r.right() - half.x - 3.0), mid.y + up);
        p.rect(Rect::from_center_size(mid, half * 2.0), 9.0, c.crust, Stroke::new(2.0, ring), egui::StrokeKind::Inside);
        p.text(mid, Align2::CENTER_CENTER, n.to_string(), f(11.0), ink);
    }
}

/// Arrow keys on a dot: left and right for pitch, up and down for height.
fn arrows(ui: &Ui, r: &egui::Response) -> (f32, f32) {
    if !r.has_focus() {
        return (0.0, 0.0);
    }
    ui.memory_mut(|m| m.set_focus_lock_filter(r.id, egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() }));
    ui.input(|i| {
        let n = |k: Key| i.num_presses(k) as f32;
        (n(Key::ArrowRight) - n(Key::ArrowLeft), n(Key::ArrowUp) - n(Key::ArrowDown))
    })
}

fn menu(app: &App, at: &At, s: &Step, k: &EffectKind, n: usize) -> Vec<Item> {
    let on = is_on(k, s, n);
    let mut v = vec![];
    let (to, id) = (at.clone(), format!("b{n}on"));
    v.push(item(if on { "Turn this band off" } else { "Turn this band on" }, move |a| a.set_param(&to, &id, if on { 0.0 } else { 1.0 })).icon(ic::POWER));
    if let Some(p) = param(k, n, "type") {
        let cur = value(s, Some(p)).round() as usize;
        v.push(more("Shape", p.choices.iter().enumerate().map(|(i, name)| {
            let (to, id) = (at.clone(), p.id.clone());
            item(name, move |a| a.set_param(&to, &id, i as f32)).tick(i == cur)
        }).collect()));
    }
    let back: Vec<(String, f32)> = ["freq", "gain", "q"].iter().filter_map(|w| param(k, n, w)).map(|p| (p.id.clone(), p.def)).collect();
    let to = at.clone();
    v.push(item("Put this band back", move |a| back.iter().for_each(|(id, d)| a.set_param(&to, id, *d))).icon(ic::REFRESH));
    v.push(line());
    for (what, name) in [("freq", "Pitch"), ("gain", "Gain"), ("q", "Sharpness")] {
        if let Some(p) = param(k, n, what) {
            v.push(more(name, param_menu(app, at, s, p)));
        }
    }
    v
}

/// Every band that is on, lowest first, to choose one.
fn list(at: &At, s: &Step, k: &EffectKind, now: usize) -> Vec<Item> {
    let v: Vec<Item> = by_pitch(k, s).iter().map(|&(n, b)| {
        let hz = param(k, n, "freq").map_or(String::new(), |p| shown(p, b.hz));
        let shape = param(k, n, "type").and_then(|p| p.choices.get(b.shape as usize)).map_or("", String::as_str);
        let key = App::fold_key(at);
        item(&format!("Band {n}: {shape}, {hz}"), move |a| a.band = Some((key.clone(), n))).tick(n == now)
    }).collect();
    if v.is_empty() { vec![item("No bands are on yet", |_| {}).when(false)] } else { v }
}

/// EQ Hundred's way to a band: step along the ones that are on, choose from a list, or add one.
fn chooser(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step, k: &EffectKind, now: usize) {
    let id = nid("eq", &App::fold_key(at));
    let on = by_pitch(k, s);
    let cell = |x: f32, w: f32| Rect::from_min_size(r.min + vec2(x, 0.0), vec2(w, 24.0));
    let wide = (r.width().min(CELL.x * 3.0) - 3.0 * 32.0).max(40.0);
    let here = on.iter().position(|b| b.0 == now);
    let hz = band(k, s, now).hz;
    let others = on.iter().any(|b| b.0 != now);
    let mut to = None;
    let back = kit::icon(ic::LEFT, "Band before").enabled(others).show(ui, cell(0.0, 24.0), id.with("before"));
    kit::help(&back, || "Go to the next band down in pitch.".into());
    if back.clicked() && others {
        let i = here.unwrap_or_else(|| on.partition_point(|b| b.1.hz < hz));
        to = Some(on[(i + on.len() - 1) % on.len()].0);
    }
    let q = cell(32.0, wide);
    let pick = kit::drop(ui, q, id.with("choose"), &if here.is_some() { format!("Band {now}") } else { format!("Band {now} (off)") }, "", "Band");
    kit::help(&pick, || format!("{} of {} bands are on. Click to choose one.", on.len(), count(k)));
    if pick.clicked() {
        app.menu = Some(Menu::under(q, list(at, s, k, now)));
    }
    on_right(app, &pick, |a| menu(a, at, s, k, now));
    let next = kit::icon(ic::RIGHT, "Band after").enabled(others).show(ui, cell(wide + 40.0, 24.0), id.with("after"));
    kit::help(&next, || "Go to the next band up in pitch.".into());
    if next.clicked() && others {
        let i = here.map_or_else(|| on.partition_point(|b| b.1.hz < hz), |i| i + 1);
        to = Some(on[i % on.len()].0);
    }
    let room = on.len() < count(k);
    let new = kit::icon(ic::PLUS, "Add a band").enabled(room).show(ui, cell(wide + 72.0, 24.0), id.with("add"));
    kit::help(&new, || if room { "Add a band in the widest gap.".into() } else { format!("All {} bands are on.", count(k)) });
    if new.clicked() && room {
        to = add(app, at, s, k, gap(k, s), 0.0);
    }
    if let Some(n) = to {
        ui.data_mut(|d| d.insert_temp(chosen_key(at), n));
    }
}

fn controls(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step, k: &EffectKind, now: usize) {
    let c = pal();
    let id = nid("eq", &App::fold_key(at));
    let w = ((r.width().min(CELL.x * 3.0) - 4.0 * (EIGHT - 1) as f32) / EIGHT as f32).floor();
    let many = count(k) > EIGHT;
    if many {
        chooser(app, ui, r, at, s, k, now);
    }
    for n in (1..=EIGHT).filter(|_| !many) {
        let q = Rect::from_min_size(r.min + vec2((n - 1) as f32 * (w + 4.0), 0.0), vec2(w, 24.0));
        let on = is_on(k, s, n);
        let (glyph, name) = (n.to_string(), format!("Band {n}"));
        let b = kit::icon(&glyph, &name).size(12.0).lit(n == now, c.accent).ink(if on { c.text } else { c.dim }).show(ui, q, id.with(("pick", n)));
        if b.clicked() {
            ui.data_mut(|d| d.insert_temp(chosen_key(at), n));
        }
        if b.double_clicked() {
            app.set_param(at, &format!("b{n}on"), if on { 0.0 } else { 1.0 });
        }
        kit::help(&b, || format!("Band {n} is {}. Click to see its controls, double-click to turn it {}.", if on { "on" } else { "off" }, if on { "off" } else { "on" }));
        on_right(app, &b, |a| menu(a, at, s, k, n));
    }
    let cells = [("on", "On", 1), ("type", "Shape", 2), ("freq", "Pitch", 1), ("gain", "Gain", 1), ("q", "Sharpness", 1), ("route", "Channels", 2), ("out", "Output", 1)];
    let r = r.with_min_y(r.top() + PICKS);
    let fit = |w: f32| {
        let cols = ((w + 1.0) / CELL.x).floor().max(2.0) as usize;
        let (mut x, mut y) = (0, 0);
        let v: Vec<(usize, usize)> = cells.iter().map(|&(_, _, n)| {
            if x + n > cols {
                (x, y) = (0, y + 1);
            }
            x += n;
            (x - n, y)
        }).collect();
        (v, y + 1)
    };
    let mut draw = |ui: &mut Ui, o: Pos2, places: &[(usize, usize)]| {
        for (&(what, name, n), &(x, y)) in cells.iter().zip(places) {
            let q = Rect::from_min_size(o + vec2(x as f32 * CELL.x, y as f32 * CELL.y), vec2(n as f32 * CELL.x, CELL.y));
            let of = if what == "out" { k.params.iter().rev().find(|p| p.id == what) } else { param(k, now, what) };
            if let Some(p) = of.filter(|_| q.intersects(ui.clip_rect())) {
                control_as(app, ui, q, at, s, p, name);
            }
        }
    };
    let (places, rows) = fit(r.width());
    if rows as f32 * CELL.y <= r.height() + 1.0 {
        draw(ui, r.min, &places);
    } else {
        scroll(ui, r.with_max_x(r.right() + 6.0), &format!("eq{}", App::fold_key(at)), |ui, o, w| {
            let (places, rows) = fit(w);
            draw(ui, o, &places);
            rows as f32 * CELL.y
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::Stage;

    /// A window with one EQ Eight whose first band is a bell at 1 kHz, and where that dot is.
    fn setup() -> (Stage, At) {
        with("eq8")
    }

    fn with(kind: &str) -> (Stage, At) {
        let (app, _) = App::demo();
        let mut s = Stage::new(app, 1440.0, 900.0);
        let id = s.app.ses.returns.iter().find(|r| r.effects.is_empty()).unwrap().id.clone();
        s.app.pick(&id, false, false);
        s.app.add_step(&id, Step { kind: kind.into(), on: true, ..Default::default() }, None);
        let chain = s.app.step.clone().unwrap().0;
        let at = (chain, vec![0]);
        s.app.set_param(&at, "b1on", 1.0);
        s.settle();
        (s, at)
    }

    fn dot(s: &Stage, at: &At, n: usize) -> Pos2 {
        s.ctx.read_response(nid("eq", &App::fold_key(at)).with(n)).expect("the dot is drawn").rect.center()
    }

    fn get(s: &Stage, at: &At, id: &str) -> f32 {
        let step = s.app.fx.chain(&at.0).unwrap().at(&at.1).unwrap();
        let k = s.app.fx.kinds.iter().find(|k| k.id == step.kind).unwrap();
        value(step, k.params.iter().find(|p| p.id == id))
    }

    fn press(s: &mut Stage, at: &At, what: &str) {
        let r = s.ctx.read_response(nid("eq", &App::fold_key(at)).with(what)).expect("the button is drawn").rect;
        s.click(r.center());
        s.settle();
    }

    fn chosen(s: &Stage, at: &At) -> usize {
        s.ctx.data(|d| d.get_temp(chosen_key(at))).unwrap_or(1)
    }

    #[test]
    fn a_hundred_bands_are_added_and_stepped_through() {
        let (mut s, at) = with(eq100::KIND);
        press(&mut s, &at, "add");
        press(&mut s, &at, "add");
        assert_eq!((chosen(&s, &at), get(&s, &at, "b3on")), (3, 1.0));
        let pitch = |s: &Stage, n: usize| get(s, &at, &format!("b{n}freq"));
        assert!(pitch(&s, 2) < 400.0 && pitch(&s, 3) > 2000.0, "each goes in the widest gap: {} and {}", pitch(&s, 2), pitch(&s, 3));
        let mut seen = vec![];
        for _ in 0..3 {
            press(&mut s, &at, "after");
            seen.push(chosen(&s, &at));
        }
        assert_eq!(seen, [2, 1, 3], "up in pitch, then round again");
        press(&mut s, &at, "before");
        assert_eq!(chosen(&s, &at), 1);
        s.app.band = Some((App::fold_key(&at), 2));
        s.settle();
        assert_eq!(chosen(&s, &at), 2, "chosen from the list");
        press(&mut s, &at, "choose");
        assert!(s.app.menu.is_some());
    }

    #[test]
    fn the_hundredth_band_works_like_the_first() {
        let (mut s, at) = with(eq100::KIND);
        for n in 2..=99 {
            s.app.set_param(&at, &format!("b{n}on"), 1.0);
            s.app.set_param(&at, &format!("b{n}freq"), 30.0 * 1.06f32.powi(n));
        }
        s.settle();
        press(&mut s, &at, "add");
        assert_eq!((chosen(&s, &at), get(&s, &at, "b100on")), (100, 1.0));
        let a = dot(&s, &at, 100);
        s.drag(a, a + vec2(0.0, -30.0), false);
        s.settle();
        assert!(get(&s, &at, "b100gain") > 3.0);
        press(&mut s, &at, "add");
        assert_eq!(chosen(&s, &at), 100, "there is no band 101");
        let step = s.app.fx.chain(&at.0).unwrap().at(&at.1).unwrap();
        let k = s.app.fx.kinds.iter().find(|k| k.id == eq100::KIND).unwrap();
        assert!(in_use(k, step, "b100gain") && in_use(k, step, "out"));
        assert!(!in_use(k, &Step::default(), "b100gain"));
    }

    #[test]
    fn crowded_dots_each_take_their_own_press() {
        let (mut s, at) = with(eq100::KIND);
        for n in 1..=36 {
            s.app.set_param(&at, &format!("b{n}on"), 1.0);
            s.app.set_param(&at, &format!("b{n}freq"), 30.0 * 1.19f32.powi(n));
        }
        s.settle();
        for n in [5, 20, 19, 21, 34] {
            let to = dot(&s, &at, n);
            s.click(to);
            s.settle();
            assert_eq!(chosen(&s, &at), n);
        }
    }

    #[test]
    fn a_dot_drags_pitch_and_gain_together() {
        let (mut s, at) = setup();
        let a = dot(&s, &at, 1);
        s.drag(a, a + vec2(60.0, -30.0), false);
        s.settle();
        assert!(get(&s, &at, "b1freq") > 1500.0 && get(&s, &at, "b1gain") > 3.0, "{} Hz, {} dB", get(&s, &at, "b1freq"), get(&s, &at, "b1gain"));
        let b = dot(&s, &at, 1);
        assert!((b - a - vec2(60.0, -30.0)).length() < 2.0, "the dot stays under the pointer: moved {:?}", b - a);
        assert_eq!(get(&s, &at, "b1q"), 1.0, "sharpness is left alone");
    }

    #[test]
    fn a_cut_drags_its_sharpness_instead() {
        let (mut s, at) = setup();
        s.app.set_param(&at, "b1type", 0.0);
        s.settle();
        let a = dot(&s, &at, 1);
        s.drag(a, a + vec2(0.0, -30.0), false);
        assert!(get(&s, &at, "b1q") > 1.4 && get(&s, &at, "b1gain") == 0.0 && get(&s, &at, "b1freq") == 1000.0);
    }

    #[test]
    fn double_clicks_add_and_switch_bands() {
        let (mut s, at) = setup();
        let a = dot(&s, &at, 1);
        s.double_click(a + vec2(-80.0, -40.0));
        s.settle();
        assert_eq!(get(&s, &at, "b2on"), 1.0, "a new band");
        assert!(get(&s, &at, "b2freq") < 700.0 && get(&s, &at, "b2gain") > 3.0);
        assert!((dot(&s, &at, 2) - a - vec2(-80.0, -40.0)).length() < 2.0, "it lands where it was asked for");
        s.double_click(a);
        s.settle();
        assert_eq!(get(&s, &at, "b1on"), 0.0, "off again");
    }

    #[test]
    fn the_sound_behind_can_be_turned_off_and_stays_inside() {
        assert!(reach(-200.0, 20.0) == 0.0 && reach(24.0, 20_000.0) == 1.0);
        assert!((reach(-30.0, 1000.0) - reach(-33.0, 2000.0)).abs() < 1e-4, "an even mix looks level");
        let (mut s, _) = setup();
        assert!(s.app.saved.show.eq);
        crate::settings::set(&mut s.app, "@show.eq", serde_json::json!(false));
        s.settle();
        assert!(!s.app.saved.show.eq);
    }

    #[test]
    fn arrows_move_a_dot_both_ways() {
        let (mut s, at) = setup();
        s.click(dot(&s, &at, 1));
        s.ctx.memory_mut(|m| m.request_focus(nid("eq", &App::fold_key(&at)).with(1usize)));
        s.settle();
        s.key(Key::ArrowUp, Default::default());
        s.key(Key::ArrowLeft, Default::default());
        assert!(get(&s, &at, "b1gain") > 0.4 && get(&s, &at, "b1freq") < 1000.0);
    }
}
