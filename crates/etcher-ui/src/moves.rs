//! LFO, Envelope Follower and Shaper: their picture, and the settings they move.

use crate::app::{nid, App, At};
use crate::devices::{by_ear, param_menu, shown, to01};
use crate::kit;
use crate::measure::{frame, step_key};
use crate::model::{Fx, MacroMap, Param, Step};
use crate::overlay::{item, line, more, on_right, scroll, Item, Menu};
use crate::theme::{f, ic, mix, pal};
use eframe::egui::{self, pos2, vec2, Align2, CursorIcon, Pos2, Rect, Sense, Shape, Stroke, Ui};
use etcher_fx::modulate::{between, curve, NODES};
use etcher_fx::MOVERS;
use std::sync::Arc;

/// The most settings one device can move, as in the engine.
const MOST: usize = 32;
const ROW: f32 = 26.0;
/// Seconds of movement kept for the picture.
const KEEP: f64 = 5.0;

pub fn has(kind: &str) -> bool {
    MOVERS.contains(&kind)
}

/// The Shaper's points are dragged in its picture, so they get no knobs.
pub fn drawn(kind: &str, param: &str) -> bool {
    kind == "shaper" && param.strip_prefix('p').is_some_and(|n| n.parse::<usize>().is_ok())
}

/// Buttons that act once can't be held at a value.
fn can_hold(kind: &str, param: &str) -> bool {
    !(matches!(param, "clear" | "undo") || kind == "looper" && matches!(param, "capture" | "overdub" | "play"))
}

fn walk<'a>(list: &'a [Step], path: &mut Vec<usize>, see: &mut dyn FnMut(&[usize], &'a Step)) {
    for (i, s) in list.iter().enumerate() {
        path.push(i);
        see(path, s);
        walk(&s.effects, path, see);
        path.pop();
    }
}

fn find<'a>(list: &'a [Step], id: &str) -> Option<&'a Step> {
    list.iter().find_map(|s| if s.id == id { Some(s) } else { find(&s.effects, id) })
}

pub struct By<'a> {
    pub name: &'a str,
    pub key: String,
    pub on: bool,
    pub map: &'a MacroMap,
}

/// The device that moves this setting. The last one wins, as in the engine.
pub fn by<'a>(fx: &'a Fx, chain: &str, step: &str, param: &str) -> Option<By<'a>> {
    if step.is_empty() {
        return None;
    }
    let mut out = None;
    walk(&fx.chain(chain)?.effects, &mut vec![], &mut |path, s| {
        if let Some(map) = s.maps.iter().find(|m| m.step == step && m.param == param) {
            out = Some(By { name: s.title(&fx.kinds), key: step_key(path, s), on: s.on, map });
        }
    });
    out
}

/// Where the moved setting stands right now.
pub fn live(app: &App, chain: &str, by: &By, p: &Param) -> Option<f32> {
    let m = app.moves.get(&(chain.to_string(), by.key.clone())).filter(|_| by.on)?;
    Some(between(p.min, p.max, by.map.min, by.map.max, m.0))
}

/// Lets the device at `path` move a setting, or stops it.
fn tie(a: &mut App, chain: &str, path: &[usize], step: &str, p: &Param, on: bool) {
    a.edit_chain(chain, |c| {
        let Some(s) = c.at_mut(path) else { return false };
        s.maps.retain(|m| !(m.step == step && m.param == p.id));
        if on {
            s.maps.push(MacroMap { step: step.into(), param: p.id.clone(), min: p.min, max: p.max });
        }
        true
    });
}

/// The "Move it with" part of a setting's menu.
pub fn menu(app: &App, at: &At, s: &Step, p: &Param) -> Item {
    let fx = &app.fx;
    let mut sub = vec![];
    if let Some(c) = fx.chain(&at.0) {
        walk(&c.effects, &mut vec![], &mut |path, m| {
            if !has(&m.kind) || path == at.1.as_slice() {
                return;
            }
            let now = m.maps.iter().any(|x| x.step == s.id && x.param == p.id);
            let (chain, path, step, p) = (at.0.clone(), path.to_vec(), s.id.clone(), p.clone());
            sub.push(item(m.title(&fx.kinds), move |a| tie(a, &chain, &path, &step, &p, !now)).tick(now).when(now || m.maps.len() < MOST));
        });
    }
    if !sub.is_empty() {
        sub.push(line());
    }
    for kind in MOVERS {
        let name = fx.kinds.iter().find(|k| k.id == *kind).map_or(*kind, |k| k.name.as_str());
        let (at, step, p) = (at.clone(), s.id.clone(), p.clone());
        sub.push(item(&format!("New {name}"), move |a| {
            let Some((&i, up)) = at.1.split_last() else { return };
            let new = Step {
                kind: kind.to_string(),
                on: true,
                maps: vec![MacroMap { step: step.clone(), param: p.id.clone(), min: p.min, max: p.max }],
                ..Default::default()
            };
            a.edit_chain(&at.0, |c| {
                let Some(l) = c.list_mut(up) else { return false };
                l.insert((i + 1).min(l.len()), new);
                true
            });
        }).icon(ic::PLUS));
    }
    more("Move it with", sub).icon(ic::WAVE).when(!s.id.is_empty() && can_hold(&s.kind, &p.id))
}

/// Every setting in the chain this device could move, device by device.
fn targets(app: &App, at: &At, s: &Step) -> Vec<Item> {
    let fx = &app.fx;
    let mut v = vec![];
    let Some(c) = fx.chain(&at.0) else { return v };
    walk(&c.effects, &mut vec![], &mut |path, t| {
        let Some(k) = fx.kinds.iter().find(|k| k.id == t.kind) else { return };
        if t.id.is_empty() || path == at.1.as_slice() {
            return;
        }
        let tied = |p: &Param| s.maps.iter().any(|m| m.step == t.id && m.param == p.id);
        let sub: Vec<Item> = k.params.iter().filter(|p| can_hold(&k.id, &p.id) && (tied(p) || crate::eq::in_use(k, t, &p.id))).map(|p| {
            let now = tied(p);
            let (at, step, p2) = (at.clone(), t.id.clone(), p.clone());
            item(&p.label, move |a| tie(a, &at.0, &at.1, &step, &p2, !now)).tick(now).when(now || s.maps.len() < MOST)
        }).collect();
        if !sub.is_empty() {
            v.push(more(t.title(&fx.kinds), sub));
        }
    });
    if v.is_empty() {
        v.push(item("No other Etcher device here yet", |_| {}).when(false));
    }
    v
}

pub fn show(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step) {
    let list = (28.0 + ROW * s.maps.len() as f32).min((r.height() * 0.55).max(28.0));
    let y = r.bottom() - list;
    let pic = r.with_max_y(y - 6.0);
    if pic.height() >= 32.0 {
        if s.kind == "shaper" { shape(app, ui, pic, at, s) } else { past(app, ui, pic, at, s) }
    }
    moved(app, ui, r.with_min_y(y), at, s);
}

/// The last few seconds of movement.
fn past(app: &App, ui: &mut Ui, r: Rect, at: &At, s: &Step) {
    let c = pal();
    frame(ui, r);
    let id = nid("moves", &App::fold_key(at));
    let now = ui.input(|i| i.time);
    let at_now = app.moves.get(&(at.0.clone(), step_key(&at.1, s))).filter(|_| s.on).map(|m| m.0);
    let mut past: Arc<Vec<(f64, f32)>> = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    if let Some(v) = at_now.filter(|_| past.last().is_none_or(|l| now - l.0 >= 0.015)) {
        let l = Arc::make_mut(&mut past);
        l.push((now, v));
        l.retain(|q| now - q.0 <= KEEP);
        ui.data_mut(|d| d.insert_temp(id, past.clone()));
    }
    let area = r.shrink2(vec2(10.0, 8.0));
    let p = ui.painter().with_clip_rect(r.shrink(2.0).intersect(ui.clip_rect()));
    p.hline(area.x_range(), area.center().y.round() + 0.5, Stroke::new(1.0, mix(c.crust, c.s1, 0.6)));
    let y = |v: f32| area.bottom() - area.height() * v.clamp(0.0, 1.0);
    let dots: Vec<Pos2> = past.iter().filter(|q| now - q.0 <= KEEP).map(|q| pos2(area.right() - 6.0 - (area.width() - 6.0) * ((now - q.0) / KEEP) as f32, y(q.1))).collect();
    if let Some(v) = at_now {
        if dots.len() > 1 {
            p.add(Shape::line(dots, Stroke::new(2.0, c.mauve)));
        }
        p.circle_filled(pos2(area.right() - 6.0, y(v)), 4.0, c.text);
    } else {
        kit::text(&p, area, Align2::CENTER_CENTER, if s.on { "Waiting for sound" } else { "Turned off" }, f(12.0), c.dim);
    }
}

/// The Shaper's line. Its points are dragged up and down.
fn shape(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step) {
    let c = pal();
    frame(ui, r);
    let fx = app.fx.clone();
    let Some(k) = fx.kinds.iter().find(|k| k.id == s.kind) else { return };
    let of = |id: &str| s.params.get(id).copied().unwrap_or_else(|| k.params.iter().find(|p| p.id == id).map_or(0.0, |p| p.def));
    let nodes: [f32; NODES] = std::array::from_fn(|i| of(&format!("p{}", i + 1)) / 100.0);
    let area = r.shrink2(vec2(12.0, 10.0));
    let p = ui.painter().with_clip_rect(r.shrink(2.0).intersect(ui.clip_rect()));
    for i in 0..=4 {
        p.vline((area.left() + area.width() * i as f32 / 4.0).round() + 0.5, area.y_range(), Stroke::new(1.0, mix(c.crust, c.s1, 0.6)));
    }
    let y = |v: f32| area.bottom() - area.height() * v.clamp(0.0, 1.0);
    let join = of("join") as usize;
    // The end belongs to the next time round, so stop just short of it.
    let line = (0..=160).map(|i| i as f32 / 160.0).map(|x| pos2(area.left() + area.width() * x, y(curve(&nodes, join, x.min(0.9999))))).collect();
    p.add(Shape::line(line, Stroke::new(2.0, if s.on { c.mauve } else { c.dim })));
    if let Some(m) = app.moves.get(&(at.0.clone(), step_key(&at.1, s))).filter(|_| s.on) {
        let x = area.left() + area.width() * m.1.clamp(0.0, 1.0);
        p.vline(x, area.y_range(), Stroke::new(1.0, c.dim));
        p.circle_filled(pos2(x, y(m.0)), 4.0, c.text);
    }
    let id = nid("shape", &App::fold_key(at));
    for (i, v) in nodes.iter().enumerate() {
        let Some(q) = k.params.iter().find(|q| q.id == format!("p{}", i + 1)) else { continue };
        let mid = pos2(area.left() + area.width() * i as f32 / NODES as f32, y(*v));
        let b = ui.interact(Rect::from_center_size(mid, vec2(20.0, 20.0)), id.with(i), Sense::click_and_drag()).on_hover_cursor(CursorIcon::ResizeVertical);
        b.widget_info(|| egui::WidgetInfo::slider(true, *v as f64, &q.label));
        let hot = b.hovered() || b.dragged() || b.has_focus();
        p.circle(mid, if hot { 6.0 } else { 5.0 }, c.crust, Stroke::new(2.0, if hot { c.text } else { c.blue }));
        let to = if b.double_clicked() {
            Some(q.def)
        } else if let Some(at) = b.interact_pointer_pos().filter(|_| b.dragged()) {
            Some(((area.bottom() - at.y) / area.height()).clamp(0.0, 1.0) * 100.0)
        } else {
            let d = kit::key_travel(ui, &b);
            (d != 0.0).then(|| (v * 100.0 + d * 100.0).clamp(0.0, 100.0))
        };
        if let Some(x) = to.map(f32::round).filter(|x| (x - v * 100.0).abs() > 0.01) {
            app.set_param(at, &q.id, x);
        }
        kit::help(&b, || format!("{}: {}. Drag it up or down.", q.label, shown(q, v * 100.0)));
        on_right(app, &b, |a| param_menu(a, at, s, q));
    }
}

/// The settings this device moves, and how far.
fn moved(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step) {
    let c = pal();
    let id = nid("moved", &App::fold_key(at));
    let head = r.with_max_y(r.top() + 24.0);
    let add = head.with_min_x(head.right() - kit::btn("Add setting").icon(ic::PLUS).wants(ui.painter()));
    let say = match s.maps.len() {
        0 => "Moves nothing yet".to_string(),
        1 => "Moves 1 setting".to_string(),
        n => format!("Moves {n} settings"),
    };
    kit::text(ui.painter(), head.with_max_x(add.left() - 8.0), Align2::LEFT_CENTER, &say, f(12.0), if s.maps.is_empty() { c.yellow } else { c.dim });
    if kit::btn("Add setting").icon(ic::PLUS).show(ui, add, id.with("add")).clicked() {
        app.menu = Some(Menu::under(add, targets(app, at, s)));
    }
    let rows = r.with_min_y(head.bottom() + 4.0);
    if s.maps.is_empty() || rows.height() < 12.0 {
        return;
    }
    let fx = app.fx.clone();
    let Some(chain) = fx.chain(&at.0) else { return };
    let mut draw = |ui: &mut Ui, o: Pos2, w: f32| {
        for (i, m) in s.maps.iter().enumerate() {
            let q = Rect::from_min_size(o + vec2(0.0, i as f32 * ROW), vec2(w, ROW));
            if !q.intersects(ui.clip_rect()) {
                continue;
            }
            let Some(t) = find(&chain.effects, &m.step) else { continue };
            let Some(p) = fx.kinds.iter().find(|k| k.id == t.kind).and_then(|k| k.params.iter().find(|p| p.id == m.param)) else { continue };
            let id = id.with((&m.step, &m.param));
            let bin = Rect::from_center_size(pos2(q.right() - 11.0, q.center().y), vec2(22.0, 22.0));
            let to = Rect::from_min_max(pos2(bin.left() - 66.0, q.top() + 2.0), pos2(bin.left() - 4.0, q.bottom() - 2.0));
            let from = to.translate(vec2(-66.0, 0.0));
            let name = q.with_max_x(from.left() - 6.0);
            let full = format!("{} {}", t.title(&fx.kinds), p.label);
            kit::text(ui.painter(), name, Align2::LEFT_CENTER, &full, f(12.0), c.text);
            kit::help(&ui.interact(name, id.with("name"), Sense::hover()), || full.clone());
            end(app, ui, from, id.with("from"), at, i, m, p, false);
            end(app, ui, to, id.with("to"), at, i, m, p, true);
            if kit::icon(ic::CLOSE, "Stop moving this").quiet().show(ui, bin, id.with("bin")).clicked() {
                tie(app, &at.0, &at.1, &m.step, p, false);
            }
        }
    };
    let need = ROW * s.maps.len() as f32;
    if need <= rows.height() + 1.0 {
        draw(ui, rows.min, rows.width());
    } else {
        scroll(ui, rows, &format!("moved{}", App::fold_key(at)), |ui, o, w| {
            draw(ui, o, w);
            need
        });
    }
}

/// One end of a moved setting's range. A drag is kept here and saved when it ends.
#[allow(clippy::too_many_arguments)]
fn end(app: &mut App, ui: &mut Ui, r: Rect, id: egui::Id, at: &At, i: usize, m: &MacroMap, p: &Param, top: bool) {
    let saved = if top { m.max } else { m.min };
    let key = id.with("draft");
    let draft: Option<f32> = ui.data(|d| d.get_temp(key));
    let v = draft.unwrap_or(saved);
    let tidy = |x: f32| if p.kind == "number" { x } else { x.round() }.clamp(p.min, p.max);
    let scale = if by_ear(p) { v.abs().max(p.min) * 0.01 } else { (p.max - p.min) / 200.0 };
    let name = format!("{} {}", p.label, if top { "goes up to" } else { "starts from" });
    let (b, got) = kit::number(ui, r, id, v, (p.min, p.max), if top { p.max } else { p.min }, scale, &shown(p, tidy(v)), &name);
    kit::help(&b, || name.clone());
    if b.dragged() {
        if let Some(x) = got {
            ui.data_mut(|d| d.insert_temp(key, x.clamp(p.min, p.max)));
        }
        return;
    }
    if draft.is_some() {
        ui.data_mut(|d| d.remove::<f32>(key));
    }
    let Some(x) = got.or(draft).map(tidy).filter(|x| *x != saved) else { return };
    a_range(app, at, i, x, top);
}

fn a_range(app: &mut App, at: &At, i: usize, x: f32, top: bool) {
    app.edit_chain(&at.0, |c| {
        c.at_mut(&at.1).and_then(|s| s.maps.get_mut(i)).map(|m| if top { m.max = x } else { m.min = x }).is_some()
    });
}

/// A dot on a knob's ring showing where a moved setting stands.
pub fn mark(app: &App, ui: &Ui, knob: Rect, chain: &str, by: &By, p: &Param) {
    if let Some(v) = live(app, chain, by, p) {
        let c = pal();
        let at = kit::on_ring(knob, to01(p, v));
        ui.painter().circle(at, 3.5, c.mauve, Stroke::new(1.5, c.base));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn setup() -> (App, At, At, Param) {
        let (mut app, _) = App::demo();
        let id = app.ses.returns.iter().find(|r| r.effects.is_empty()).unwrap().id.clone();
        for (kind, name) in [("auto-pan", "one"), ("lfo", "two")] {
            app.add_step(&id, Step { kind: kind.into(), on: true, id: name.into(), ..Default::default() }, None);
        }
        let chain = app.step.clone().unwrap().0;
        let p = app.fx.kinds.iter().find(|k| k.id == "auto-pan").unwrap().params.iter().find(|p| p.kind == "number").unwrap().clone();
        (app, (chain.clone(), vec![0]), (chain, vec![1]), p)
    }

    #[test]
    fn a_setting_is_tied_shown_and_let_go() {
        let (mut app, pan, lfo, p) = setup();
        tie(&mut app, &lfo.0, &lfo.1, "one", &p, true);
        tie(&mut app, &lfo.0, &lfo.1, "one", &p, true);
        let fx = app.fx.clone();
        let b = by(&fx, &pan.0, "one", &p.id).expect("it follows the LFO");
        assert_eq!((b.name, b.map.min, b.map.max), ("LFO", p.min, p.max));
        app.moves.insert((lfo.0.clone(), "two".into()), (1.0, 0.0));
        assert_eq!(live(&app, &pan.0, &b, &p), Some(p.max));
        a_range(&mut app, &lfo, 0, p.min, true);
        let s = app.fx.chain(&lfo.0).unwrap().at(&lfo.1).unwrap().clone();
        assert_eq!((s.maps.len(), s.maps[0].max), (1, p.min));
        assert_eq!(json!(s)["maps"][0]["step"], "one", "the engine is sent what it moves");
        tie(&mut app, &lfo.0, &lfo.1, "one", &p, false);
        assert!(by(&app.fx, &pan.0, "one", &p.id).is_none());
    }

    #[test]
    fn a_device_is_never_offered_itself() {
        let (app, _, lfo, _) = setup();
        let s = app.fx.chain(&lfo.0).unwrap().at(&lfo.1).unwrap().clone();
        assert_eq!(targets(&app, &lfo, &s).len(), 1);
    }

    #[test]
    fn only_the_shapers_points_lose_their_knobs() {
        assert!(drawn("shaper", "p1") && drawn("shaper", "p8"));
        assert!(!drawn("shaper", "smooth") && !drawn("lfo", "phase") && !drawn("equaliser", "p1"));
    }
}
