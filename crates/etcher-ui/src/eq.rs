//! EQ Eight: its curve, with a dot to drag for each band, and the chosen band's controls.

use crate::app::{nid, App, At};
use crate::devices::{control_as, from01, param_menu, shown, to01, CELL};
use crate::kit;
use crate::measure::{frame, marks};
use crate::model::{EffectKind, Param, Step};
use crate::overlay::{item, line, more, on_right, scroll, Item};
use crate::theme::{f, ic, mix, pal};
use eframe::egui::{self, pos2, vec2, Align2, CursorIcon, Key, Mesh, Pos2, Rect, Sense, Shape, Stroke, Ui};
use etcher_fx::eq::{Band, Curve};
use etcher_fx::measure::{hz_at, x_of};

pub const BANDS: usize = 8;
/// The picture reaches this far up and down, in dB.
const VIEW: f32 = 18.0;
const PICTURE: f32 = 420.0;
const PICKS: f32 = 32.0;
const DOT: f32 = 9.0;
/// The curve only differs at other rates in the last few pixels on the right.
const RATE: f32 = 48_000.0;

/// Enough columns that every control shows without scrolling, if any number does.
fn columns(h: f32) -> usize {
    if h + 1.0 >= PICKS + 3.0 * CELL.y { 3 } else { 5 }
}

pub fn width(h: f32) -> f32 {
    PICTURE + 8.0 + columns(h) as f32 * CELL.x + 16.0
}

fn value(k: &EffectKind, s: &Step, id: &str) -> f32 {
    s.params.get(id).copied().unwrap_or_else(|| k.params.iter().find(|p| p.id == id).map_or(0.0, |p| p.def))
}

fn band(k: &EffectKind, s: &Step, n: usize) -> (bool, Band) {
    let v = |part: &str| value(k, s, &format!("b{n}{part}"));
    (v("on") >= 0.5, Band { shape: v("type").round().max(0.0) as u32, hz: v("freq"), gain: v("gain"), q: v("q") })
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
    let first = (1..=BANDS).find(|&n| band(k, s, n).0).unwrap_or(1);
    let now = ui.data(|d| d.get_temp::<usize>(chosen_key(at))).unwrap_or(first);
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

    let bands: Vec<(bool, Band)> = (1..=BANDS).map(|n| band(k, s, n)).collect();
    let curves: Vec<Option<Curve>> = bands.iter().map(|(on, b)| on.then(|| Curve::new(b, RATE))).collect();
    let steps = (area.width() / 2.5).ceil().max(2.0) as usize;
    let places: Vec<(f32, f32)> = (0..=steps).map(|i| i as f32 / steps as f32).map(|t| (area.left() + area.width() * t, hz_at(0, t))).collect();
    let trace = |of: &dyn Fn(f32) -> f32| -> Vec<Pos2> { places.iter().map(|&(px, hz)| pos2(px, y(of(hz)))).collect() };
    let total = trace(&|hz| curves.iter().flatten().map(|b| b.db(hz)).sum());
    let col = if s.on { c.blue } else { c.dim };
    let mut under = Mesh::default();
    for q in &total {
        under.colored_vertex(*q, col.gamma_multiply(0.18));
        under.colored_vertex(pos2(q.x, y(0.0)), col.gamma_multiply(0.18));
    }
    for i in 0..steps as u32 {
        under.add_triangle(i * 2, i * 2 + 1, i * 2 + 2);
        under.add_triangle(i * 2 + 1, i * 2 + 2, i * 2 + 3);
    }
    p.add(Shape::mesh(under));
    if let Some(one) = curves.get(now - 1).and_then(|b| b.as_ref()).filter(|_| curves.iter().flatten().count() > 1) {
        p.add(Shape::line(trace(&|hz| one.db(hz)), Stroke::new(1.0, c.mauve.gamma_multiply(0.7))));
    }
    p.add(Shape::line(total, Stroke::new(2.0, col)));

    let id = nid("eq", &App::fold_key(at));
    let part = |n: usize, what: &str| k.params.iter().find(|q| q.id == format!("b{n}{what}"));
    // Behind the dots, so a dot always gets the press first.
    let back = ui.interact(r, id.with("back"), Sense::click());
    kit::help(&back, || if bands.iter().all(|b| b.0) { "All 8 bands are on. Drag a dot to shape the sound." } else { "Double-click to add a band here." }.into());
    if let Some(to) = back.interact_pointer_pos().filter(|_| back.double_clicked()) {
        if let Some(n) = (1..=BANDS).find(|&n| !bands[n - 1].0) {
            if let (Some(hz), Some(gain)) = (part(n, "freq"), part(n, "gain")) {
                let db = (area.center().y - to.y) / (area.height() / 2.0) * VIEW;
                let db = (db / gain.step.max(0.01)).round() * gain.step.max(0.01);
                app.set_param(at, &format!("b{n}type"), 3.0);
                app.set_param(at, &hz.id, from01(hz, (to.x - area.left()) / area.width()));
                app.set_param(at, &gain.id, db.clamp(gain.min, gain.max));
                app.set_param(at, &format!("b{n}on"), 1.0);
                ui.data_mut(|d| d.insert_temp(chosen_key(at), n));
            }
        }
    }
    // The chosen band goes last: on top when two dots share a place.
    let order = (1..=BANDS).filter(|&n| n != now && bands[n - 1].0).chain([now]);
    for n in order {
        let (on, b) = bands[n - 1];
        let (Some(hz), Some(gain), Some(q)) = (part(n, "freq"), part(n, "gain"), part(n, "q")) else { continue };
        let mid = pos2(x(b.hz), y(height(&b)).clamp(area.top(), area.bottom()));
        let hit = ui.interact(Rect::from_center_size(mid, vec2(24.0, 24.0)), id.with(n), Sense::click_and_drag()).on_hover_cursor(CursorIcon::Grab);
        hit.widget_info(|| egui::WidgetInfo::slider(true, b.hz as f64, format!("Band {n} dot")));
        if hit.is_pointer_button_down_on() || hit.gained_focus() {
            ui.data_mut(|d| d.insert_temp(chosen_key(at), n));
        }
        let hot = hit.hovered() || hit.dragged() || hit.has_focus();
        let ring = if hot { c.text } else if n == now { c.mauve } else { c.blue };
        let ring = if on && s.on { ring } else { mix(ring, c.crust, 0.5) };
        p.circle(mid, DOT, c.crust, Stroke::new(2.0, ring));
        p.text(mid, Align2::CENTER_CENTER, n.to_string(), f(11.0), if on { c.text } else { c.dim });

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
    let on = band(k, s, n).0;
    let mut v = vec![];
    let (to, id) = (at.clone(), format!("b{n}on"));
    v.push(item(if on { "Turn this band off" } else { "Turn this band on" }, move |a| a.set_param(&to, &id, if on { 0.0 } else { 1.0 })).icon(ic::POWER));
    if let Some(p) = k.params.iter().find(|p| p.id == format!("b{n}type")) {
        let cur = value(k, s, &p.id).round() as usize;
        v.push(more("Shape", p.choices.iter().enumerate().map(|(i, name)| {
            let (to, id) = (at.clone(), p.id.clone());
            item(name, move |a| a.set_param(&to, &id, i as f32)).tick(i == cur)
        }).collect()));
    }
    let back: Vec<(String, f32)> = k.params.iter().filter(|p| ["freq", "gain", "q"].iter().any(|e| p.id == format!("b{n}{e}"))).map(|p| (p.id.clone(), p.def)).collect();
    let to = at.clone();
    v.push(item("Put this band back", move |a| back.iter().for_each(|(id, d)| a.set_param(&to, id, *d))).icon(ic::REFRESH));
    v.push(line());
    for (what, name) in [("freq", "Pitch"), ("gain", "Gain"), ("q", "Sharpness")] {
        if let Some(p) = k.params.iter().find(|p| p.id == format!("b{n}{what}")) {
            v.push(more(name, param_menu(app, at, s, p)));
        }
    }
    v
}

fn controls(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step, k: &EffectKind, now: usize) {
    let c = pal();
    let id = nid("eq", &App::fold_key(at));
    let w = ((r.width().min(CELL.x * 3.0) - 4.0 * (BANDS - 1) as f32) / BANDS as f32).floor();
    for n in 1..=BANDS {
        let q = Rect::from_min_size(r.min + vec2((n - 1) as f32 * (w + 4.0), 0.0), vec2(w, 24.0));
        let on = band(k, s, n).0;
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
            let full = if what == "out" { what.to_string() } else { format!("b{now}{what}") };
            let q = Rect::from_min_size(o + vec2(x as f32 * CELL.x, y as f32 * CELL.y), vec2(n as f32 * CELL.x, CELL.y));
            if let Some(p) = k.params.iter().find(|p| p.id == full).filter(|_| q.intersects(ui.clip_rect())) {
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
        let (app, _) = App::demo();
        let mut s = Stage::new(app, 1440.0, 900.0);
        let id = s.app.ses.returns.iter().find(|r| r.effects.is_empty()).unwrap().id.clone();
        s.app.pick(&id, false, false);
        s.app.add_step(&id, Step { kind: "eq8".into(), on: true, ..Default::default() }, None);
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
        let k = s.app.fx.kinds.iter().find(|k| k.id == "eq8").unwrap();
        value(k, s.app.fx.chain(&at.0).unwrap().at(&at.1).unwrap(), id)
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
