//! The controls every panel shares, painted to exact rectangles.

use crate::model::{db_text, fader_db, fader_pos};
use crate::theme::*;
use eframe::egui::{
    self, emath::GuiRounding, epaint::PathStroke, pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, FontId, Galley, Id, Key, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui,
    WidgetInfo, Role,
};
use std::cell::RefCell;
use std::sync::Arc;

thread_local! {
    static HELP: RefCell<Option<String>> = const { RefCell::new(None) };
    static CUTS: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    static STILL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Text for the status bar while the pointer is on something. The last caller wins,
/// which is the innermost control.
pub fn say(text: impl Into<String>) {
    HELP.with(|h| *h.borrow_mut() = Some(text.into()));
}
pub fn take_help() -> Option<String> {
    HELP.with(|h| h.borrow_mut().take())
}
/// Starts keeping a list of every text that had to be cut, for the picture checks.
pub fn watch_cuts() {
    CUTS.with(|c| *c.borrow_mut() = Some(vec![]));
}
pub fn take_cuts() -> Vec<String> {
    CUTS.with(|c| c.borrow_mut().take()).unwrap_or_default()
}
/// A name for one control: the thing it belongs to, and which part it is.
pub fn nid(owner: &str, part: &str) -> Id {
    Id::unique((owner, part))
}
pub fn set_still(v: bool) {
    STILL.with(|s| s.set(v));
}
pub fn motion(secs: f32) -> f32 {
    if STILL.with(|s| s.get()) { 0.0 } else { secs }
}

pub fn help(r: &Response, text: impl FnOnce() -> String) {
    if r.hovered() || r.has_focus() || r.dragged() {
        say(text());
    }
}

pub fn cr(v: f32) -> CornerRadius {
    CornerRadius::same(v.round().clamp(0.0, 255.0) as u8)
}

/// Corner radii: cards, rows inside them, and controls.
pub fn r_card() -> f32 {
    pal().radius as f32
}
pub fn r_row() -> f32 {
    (pal().radius as f32 * 0.6).round()
}
pub fn r_ctl(h: f32) -> f32 {
    (pal().radius as f32 * 0.6).round().min(h / 2.0)
}

pub fn card(p: &Painter, r: Rect) {
    let c = pal();
    p.rect(r, cr(r_card()), c.base, edge(c.s0), StrokeKind::Inside);
}

pub fn fill(p: &Painter, r: Rect, radius: f32, c: Color32) {
    p.rect_filled(r, cr(radius), c);
}

pub fn elide(p: &Painter, s: &str, font: FontId, col: Color32, w: f32) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(s.to_string(), font, col);
    job.wrap = egui::text::TextWrapping::truncate_at_width(w.max(1.0));
    p.layout_job(job)
}

/// One line of text inside `r`, cut with an ellipsis when it cannot fit. True when it was cut.
pub fn text(p: &Painter, r: Rect, a: Align2, s: &str, font: FontId, col: Color32) -> bool {
    let g = elide(p, s, font, col, r.width());
    let at = a.anchor_size(a.pos_in_rect(&r), g.size()).min.round_to_pixels(p.pixels_per_point());
    let cut = g.elided;
    if cut {
        CUTS.with(|c| {
            if let Some(v) = c.borrow_mut().as_mut() {
                v.push(s.to_string());
            }
        });
    }
    p.galley(at, g, col);
    cut
}

pub fn width(p: &Painter, s: &str, font: FontId) -> f32 {
    p.layout_no_wrap(s.to_string(), font, Color32::WHITE).size().x
}

fn rounded(r: Rect, rad: f32) -> Vec<Pos2> {
    let rad = rad.min(r.width() / 2.0).min(r.height() / 2.0);
    let mut v = Vec::with_capacity(28);
    for (cx, cy, a0) in [(r.right() - rad, r.top() + rad, -90.0f32), (r.right() - rad, r.bottom() - rad, 0.0), (r.left() + rad, r.bottom() - rad, 90.0), (r.left() + rad, r.top() + rad, 180.0)] {
        for i in 0..=6 {
            let a = (a0 + i as f32 * 15.0).to_radians();
            v.push(pos2(cx + rad * a.cos(), cy + rad * a.sin()));
        }
    }
    v
}

/// The fill of a control tinted by a track's colour, light enough for text to read on it.
pub fn tint(col: Color32) -> Color32 {
    let c = pal();
    if c.dark { mix(c.s0, col, 0.42) } else { mix(c.base, col, 0.26) }
}

/// Fades the ends of a row that carries on out of sight.
pub fn fade(p: &Painter, r: Rect, left: bool, right: bool, bg: Color32) {
    let wide = 22.0_f32.min(r.width() / 4.0);
    for (on, a, b) in [(left, r.left(), r.left() + wide), (right, r.right(), r.right() - wide)] {
        if !on {
            continue;
        }
        let mut m = egui::Mesh::default();
        let clear = Color32::from_rgba_premultiplied(0, 0, 0, 0);
        for (x, col) in [(a, bg), (b, clear)] {
            m.colored_vertex(pos2(x, r.top()), col);
            m.colored_vertex(pos2(x, r.bottom()), col);
        }
        m.add_triangle(0, 1, 2);
        m.add_triangle(1, 2, 3);
        p.add(Shape::mesh(m));
    }
}

/// The same along the bottom, for a list that goes on below.
pub fn fade_low(p: &Painter, r: Rect, bg: Color32) {
    let mut m = egui::Mesh::default();
    for (y, col) in [(r.bottom(), bg), (r.bottom() - 22.0_f32.min(r.height() / 4.0), Color32::from_rgba_premultiplied(0, 0, 0, 0))] {
        m.colored_vertex(pos2(r.left(), y), col);
        m.colored_vertex(pos2(r.right(), y), col);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(1, 2, 3);
    p.add(Shape::mesh(m));
}

/// The accent-to-second-accent edge used for hover.
pub fn sweep(p: &Painter, r: Rect, radius: f32, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let (a, b) = (pal().accent, pal().accent2);
    let s = PathStroke::new_uv(2.0, move |q, at| mix(a, b, (at.x - q.left()) / q.width().max(1.0)).gamma_multiply(alpha));
    p.add(Shape::Path(egui::epaint::PathShape { points: rounded(r.shrink(1.0), radius - 1.0), closed: true, fill: Color32::TRANSPARENT, stroke: s }));
}

/// The one edge of a control: rest, hover, pressed, selected or focused.
pub fn edge_for(ui: &Ui, r: Rect, radius: f32, resp: &Response, rest: Option<Color32>) {
    let c = pal();
    let t = ui.ctx().animate_bool_with_time(resp.id.with("hover"), resp.hovered() && resp.enabled(), motion(0.12));
    let p = ui.painter();
    if resp.has_focus() {
        p.rect_stroke(r, cr(radius), edge(c.blue), StrokeKind::Inside);
    } else if resp.is_pointer_button_down_on() || resp.dragged() {
        p.rect_stroke(r, cr(radius), edge(c.mauve), StrokeKind::Inside);
    } else {
        if let Some(e) = rest {
            p.rect_stroke(r, cr(radius), edge(e.gamma_multiply(1.0 - t)), StrokeKind::Inside);
        }
        sweep(p, r, radius, t);
    }
}

#[derive(Clone)]
pub struct Btn<'a> {
    pub label: &'a str,
    pub icon: &'a str,
    /// Fill while on; nothing means it is not a switch.
    pub lit: Option<Color32>,
    /// Whether the switch is on, for screen readers; nothing means it is a plain button.
    pub on: Option<bool>,
    pub quiet: bool,
    /// Text colour, when it says something.
    pub ink: Option<Color32>,
    pub enabled: bool,
    pub size: f32,
    pub left: bool,
    /// Name for screen readers and help when there is no label.
    pub name: &'a str,
}

impl Default for Btn<'_> {
    fn default() -> Self {
        Btn { label: "", icon: "", lit: None, on: None, quiet: false, ink: None, enabled: true, size: 13.0, left: false, name: "" }
    }
}

pub fn btn(label: &str) -> Btn<'_> {
    Btn { label, ..Default::default() }
}
pub fn icon<'a>(glyph: &'a str, name: &'a str) -> Btn<'a> {
    Btn { icon: glyph, name, size: 16.0, ..Default::default() }
}

impl<'a> Btn<'a> {
    pub fn icon(mut self, i: &'a str) -> Self {
        self.icon = i;
        self
    }
    pub fn lit(mut self, on: bool, c: Color32) -> Self {
        self.lit = on.then_some(c);
        self.on = Some(on);
        self
    }
    /// The button most people want here: filled, but still only a button.
    pub fn main(mut self, c: Color32) -> Self {
        self.lit = Some(c);
        self
    }
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }
    pub fn ink(mut self, c: Color32) -> Self {
        self.ink = Some(c);
        self
    }
    pub fn left(mut self) -> Self {
        self.left = true;
        self
    }
    pub fn size(mut self, s: f32) -> Self {
        self.size = s;
        self
    }
    pub fn enabled(mut self, e: bool) -> Self {
        self.enabled = e;
        self
    }
    pub fn wants(&self, p: &Painter) -> f32 {
        let mut w = 20.0;
        if !self.icon.is_empty() {
            w += width(p, self.icon, f(self.size + 2.0));
        }
        if !self.label.is_empty() {
            w += width(p, self.label, f(self.size)) + if self.icon.is_empty() { 0.0 } else { 8.0 };
        }
        w.ceil()
    }

    pub fn show(self, ui: &mut Ui, r: Rect, id: Id) -> Response {
        let c = pal();
        let resp = ui.interact(r, id, if self.enabled { Sense::click() } else { Sense::hover() });
        if !ui.is_rect_visible(r) {
            return resp;
        }
        let rad = r_ctl(r.height());
        let bg = match (self.lit, self.quiet) {
            (Some(l), _) => l,
            (None, true) => Color32::TRANSPARENT,
            _ => c.s0,
        };
        let mut ink = match self.lit {
            Some(l) => ink_on(l),
            None => self.ink.unwrap_or(c.text),
        };
        if !self.enabled {
            // Plainly off, and still plain to read.
            ink = if self.lit.is_some() { ink.gamma_multiply(0.7) } else { c.off_ink() };
        }
        let p = ui.painter();
        fill(p, r, rad, bg);
        let inner = r.shrink2(vec2(if self.label.is_empty() { 0.0 } else { 9.0 }, 0.0));
        if self.label.is_empty() {
            p.text(r.center(), Align2::CENTER_CENTER, self.icon, f(self.size), ink);
        } else if self.icon.is_empty() {
            text(p, inner, if self.left { Align2::LEFT_CENTER } else { Align2::CENTER_CENTER }, self.label, f(self.size), ink);
        } else {
            let iw = width(p, self.icon, f(self.size + 2.0));
            let lw = width(p, self.label, f(self.size)).min(inner.width() - iw - 8.0);
            let x = if self.left { inner.left() } else { inner.center().x - (iw + 8.0 + lw) / 2.0 };
            p.text(pos2(x, r.center().y), Align2::LEFT_CENTER, self.icon, f(self.size + 2.0), ink);
            text(p, Rect::from_min_max(pos2(x + iw + 8.0, r.top()), pos2(inner.right() + 2.0, r.bottom())), Align2::LEFT_CENTER, self.label, f(self.size), ink);
        }
        if self.enabled {
            edge_for(ui, r, rad, &resp, None);
        }
        let name = if self.name.is_empty() { self.label } else { self.name };
        let (en, on) = (self.enabled, self.on);
        resp.widget_info(|| match on {
            Some(on) => WidgetInfo::selected(Role::Button, en, on, name),
            None => WidgetInfo::labeled(Role::Button, en, name),
        });
        resp
    }
}

/// A field that opens a list. Shows its value, with a quiet prompt when empty.
pub fn drop(ui: &mut Ui, r: Rect, id: Id, value: &str, prompt: &str, name: &str) -> Response {
    let c = pal();
    let resp = ui.interact(r, id, Sense::click());
    let rad = r_ctl(r.height());
    let p = ui.painter();
    fill(p, r, rad, c.s0);
    let arrow = r.width() > 60.0;
    let inner = Rect::from_min_max(r.min + vec2(8.0, 0.0), r.max - vec2(if arrow { 17.0 } else { 6.0 }, 0.0));
    let (s, ink) = if value.is_empty() { (prompt, c.dim) } else { (value, c.text) };
    text(p, inner, Align2::LEFT_CENTER, s, f(12.0), ink);
    if arrow {
        p.text(pos2(r.right() - 10.0, r.center().y), Align2::CENTER_CENTER, ic::DOWN, f(13.0), c.dim);
    }
    edge_for(ui, r, rad, &resp, None);
    resp.widget_info(|| {
        let mut i = WidgetInfo::labeled(Role::ComboBox, true, name);
        i.current_text_value = Some(s.to_string());
        i
    });
    resp
}

/// A flat text box. Give `id` focus to start typing in it.
pub fn field(ui: &mut Ui, r: Rect, id: Id, buf: &mut String, hint: &str) -> Response {
    let c = pal();
    let rad = r_ctl(r.height());
    fill(ui.painter(), r, rad, c.crust);
    let inner = r.shrink2(vec2(9.0, 0.0));
    // The whole box takes a click, and the words sit in the middle of its height.
    let pad = ui.interact(r, id.with("pad"), Sense::click()).on_hover_cursor(CursorIcon::Text);
    let tall = ui.painter().layout_no_wrap("Ag".into(), f(13.0), c.text).size().y;
    let mid = Rect::from_center_size(inner.center(), vec2(inner.width(), tall));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(mid).id_salt(id.with("box")));
    child.set_clip_rect(inner.intersect(ui.clip_rect()));
    let resp = child.add(
        egui::TextEdit::singleline(buf)
            .id(id)
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::ZERO)
            .font(f(13.0))
            .text_color(c.text)
            .hint_text(egui::RichText::new(hint).color(c.dim).font(f(13.0)))
            .desired_width(inner.width()),
    );
    if pad.clicked() {
        resp.request_focus();
    }
    let over = ui.rect_contains_pointer(r);
    let e = if resp.has_focus() { Some(c.blue) } else if over { Some(c.accent) } else { None };
    ui.painter().rect_stroke(r, cr(rad), edge(e.unwrap_or(c.s0)), StrokeKind::Inside);
    resp
}

/// How far a drag has moved a 0..1 value this frame. Shift makes it fine.
fn travel(ui: &Ui, resp: &Response, along: f32) -> f32 {
    if !resp.dragged() {
        return 0.0;
    }
    let fine = if ui.input(|i| i.modifiers.shift) { 0.15 } else { 1.0 };
    along * fine
}

/// Arrow and page keys on a focused control, as a change in 0..1 travel.
pub(crate) fn key_travel(ui: &Ui, resp: &Response) -> f32 {
    if !resp.has_focus() {
        return 0.0;
    }
    ui.memory_mut(|m| {
        m.set_focus_lock_filter(resp.id, egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() })
    });
    ui.input(|i| {
        let mut d = 0.0;
        for (k, v) in [(Key::ArrowUp, 0.01), (Key::ArrowRight, 0.01), (Key::ArrowDown, -0.01), (Key::ArrowLeft, -0.01), (Key::PageUp, 0.1), (Key::PageDown, -0.1)] {
            d += v * i.num_presses(k) as f32;
        }
        d
    })
}

pub fn knob(ui: &mut Ui, r: Rect, id: Id, v: f32, def: f32, centre: bool, col: Color32, name: &str) -> (Response, Option<f32>) {
    let resp = ui.interact(r, id, Sense::click_and_drag()).on_hover_cursor(CursorIcon::ResizeVertical);
    let c = pal();
    let p = ui.painter();
    let rad = (r.width().min(r.height()) / 2.0 - 2.0).max(4.0);
    let mid = r.center();
    let (a0, span) = (135f32.to_radians(), 270f32.to_radians());
    let arc = |from: f32, to: f32| -> Vec<Pos2> {
        let n = ((to - from).abs() * 28.0).ceil().max(1.0) as usize;
        (0..=n).map(|i| {
            let a = a0 + span * (from + (to - from) * i as f32 / n as f32);
            mid + vec2(a.cos(), a.sin()) * rad
        }).collect()
    };
    let lit = if resp.hovered() || resp.dragged() || resp.has_focus() { mix(col, c.text, 0.25) } else { col };
    p.line(arc(0.0, 1.0), Stroke::new(3.0, c.s1));
    let from = if centre { 0.5 } else { 0.0 };
    if (v - from).abs() > 0.004 {
        p.line(arc(from, v.clamp(0.0, 1.0)), Stroke::new(3.0, lit));
    }
    let a = a0 + span * v.clamp(0.0, 1.0);
    let dir = vec2(a.cos(), a.sin());
    p.line_segment([mid + dir * rad * 0.25, mid + dir * (rad - 1.0)], Stroke::new(2.0, c.text));
    if resp.has_focus() {
        p.circle_stroke(mid, rad + 2.0, Stroke::new(1.5, c.blue));
    }
    let mut out = None;
    if resp.double_clicked() {
        out = Some(def);
    } else {
        let d = travel(ui, &resp, -resp.drag_delta().y / 160.0) + key_travel(ui, &resp);
        if d != 0.0 {
            out = Some((v + d).clamp(0.0, 1.0));
        }
    }
    resp.widget_info(|| WidgetInfo::slider(true, v as f64, name));
    (resp, out.filter(|x| (x - v).abs() > 1e-6))
}

/// The place on a knob's ring for a value from 0 to 1.
pub fn on_ring(r: Rect, v: f32) -> Pos2 {
    let a = (135.0 + 270.0 * v.clamp(0.0, 1.0)).to_radians();
    r.center() + vec2(a.cos(), a.sin()) * (r.width().min(r.height()) / 2.0 - 2.0).max(4.0)
}

/// A level bar with its value written on it, used for sends and slim settings.
#[allow(clippy::too_many_arguments)]
pub fn bar(ui: &mut Ui, r: Rect, id: Id, v: f32, def: f32, col: Color32, left: &str, right: &str, live: bool, name: &str) -> (Response, Option<f32>) {
    let resp = ui.interact(r, id, Sense::click_and_drag()).on_hover_cursor(CursorIcon::ResizeHorizontal);
    let c = pal();
    let rad = r_ctl(r.height()).min(5.0);
    let p = ui.painter();
    fill(p, r, rad, c.s0);
    if live && v > 0.002 {
        let q = p.with_clip_rect(Rect::from_min_max(r.min, pos2(r.left() + r.width() * v.clamp(0.0, 1.0), r.bottom())).intersect(ui.clip_rect()));
        q.rect_filled(r, cr(rad), tint(col));
    }
    let ink = if live { c.text } else { c.dim };
    let inner = r.shrink2(vec2(6.0, 0.0));
    let rw = width(p, right, f(11.0));
    text(p, inner, Align2::RIGHT_CENTER, right, f(11.0), ink);
    text(p, Rect::from_min_max(inner.min, pos2(inner.right() - rw - 4.0, inner.bottom())), Align2::LEFT_CENTER, left, fb(11.0), ink);
    edge_for(ui, r, rad, &resp, None);
    let mut out = None;
    if resp.double_clicked() {
        out = Some(def);
    } else {
        let d = travel(ui, &resp, resp.drag_delta().x / r.width().max(60.0)) + key_travel(ui, &resp);
        if d != 0.0 {
            out = Some((v + d).clamp(0.0, 1.0));
        }
    }
    resp.widget_info(|| WidgetInfo::slider(true, v as f64, name));
    (resp, out.filter(|x| (x - v).abs() > 1e-6))
}

/// A long-throw fader. `db` in and out.
pub fn fader(ui: &mut Ui, r: Rect, id: Id, db: f32, name: &str) -> (Response, Option<f32>) {
    let resp = ui.interact(r, id, Sense::click_and_drag()).on_hover_cursor(CursorIcon::ResizeVertical);
    let c = pal();
    let p = ui.painter();
    let (top, bot) = (r.top() + 8.0, r.bottom() - 8.0);
    let y = |pos: f32| bot - (bot - top) * pos;
    let x = r.center().x;
    fill(p, Rect::from_min_max(pos2(x - 2.0, top), pos2(x + 2.0, bot)), 2.0, c.crust);
    let zero = y(fader_pos(0.0)).round();
    p.hline(r.x_range(), zero, Stroke::new(1.0, c.s2));
    let pos = fader_pos(db);
    let cap = Rect::from_center_size(pos2(x, y(pos)), vec2(r.width().min(26.0), 14.0)).round_to_pixels(ui.ctx().pixels_per_point());
    let on = resp.hovered() || resp.dragged();
    fill(p, cap, 4.0, if on { c.text } else { mix(c.dim, c.text, 0.35) });
    p.hline(cap.shrink(4.0).x_range(), cap.center().y, Stroke::new(2.0, c.crust));
    if resp.has_focus() {
        p.rect_stroke(cap.expand(2.0), cr(5.0), edge(c.blue), StrokeKind::Inside);
    }
    let mut out = None;
    if resp.double_clicked() {
        out = Some(0.0);
    } else {
        let d = travel(ui, &resp, -resp.drag_delta().y / (bot - top).max(1.0)) + key_travel(ui, &resp);
        if d != 0.0 {
            out = Some(fader_db((pos + d).clamp(0.0, 1.0)));
        }
    }
    resp.widget_info(|| {
        let mut i = WidgetInfo::slider(true, db as f64, name);
        i.current_text_value = Some(format!("{} dB", db_text(db)));
        i
    });
    (resp, out)
}

/// Two bars with peak marks. Levels come in as dB; the scale matches the fader's.
pub fn meter(p: &Painter, r: Rect, db: [f32; 2], hold: [f32; 2]) {
    let c = pal();
    let w = ((r.width() - 2.0) / 2.0).floor().max(2.0);
    let (top, bot) = (r.top(), r.bottom());
    let y = |d: f32| bot - (bot - top) * fader_pos(d);
    for i in 0..2 {
        let x = r.left() + i as f32 * (w + 2.0);
        fill(p, Rect::from_min_max(pos2(x, top), pos2(x + w, bot)), 2.0, c.crust);
        let seg = |lo: f32, hi: f32, col: Color32| {
            let hi = db[i].min(hi);
            if hi > lo {
                p.rect_filled(Rect::from_min_max(pos2(x, y(hi)), pos2(x + w, y(lo))), 0, col);
            }
        };
        seg(-60.0, -12.0, c.green);
        seg(-12.0, -3.0, c.yellow);
        seg(-3.0, 12.0, c.red);
        if hold[i] > -59.0 {
            let col = if hold[i] > -3.0 { c.red } else if hold[i] > -12.0 { c.yellow } else { c.green };
            let hy = y(hold[i]).round();
            p.rect_filled(Rect::from_min_max(pos2(x, hy), pos2(x + w, hy + 2.0)), 0, col);
        }
    }
}

const NOTES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

/// A note as musicians write it. Middle C, 60, is C3, as in Live.
pub fn note_name(v: f32) -> String {
    let n = v.round() as i32;
    format!("{}{}", NOTES[n.rem_euclid(12) as usize], n.div_euclid(12) - 2)
}

fn note_number(t: &str) -> Option<f32> {
    let mut c = t.trim().chars();
    let base = match c.next()?.to_ascii_uppercase() { 'C' => 0, 'D' => 2, 'E' => 4, 'F' => 5, 'G' => 7, 'A' => 9, 'B' => 11, _ => return None };
    let rest = c.as_str();
    let (shift, octave) = match rest.chars().next()? { '#' => (1, &rest[1..]), 'b' => (-1, &rest[1..]), _ => (0, rest) };
    Some((octave.parse::<i32>().ok()?.checked_add(2)?.checked_mul(12)? + base + shift) as f32)
}

/// What was typed over a number that read `shown` and stood for `v`. None leaves it as it was.
/// A value shown as "1.5 kHz" or "2.50 s" is kept in Hz or ms, so those endings count.
fn typed(text: &str, shown: &str, v: f32) -> Option<f32> {
    let t = text.trim();
    if t == shown.trim() {
        return None;
    }
    if note_number(shown).is_some() {
        if let Some(n) = note_number(t) {
            return Some(n);
        }
    }
    let end = t.find(|x: char| !(x.is_ascii_digit() || "+-.".contains(x))).unwrap_or(t.len());
    let n = t[..end].parse::<f32>().ok()?;
    let in_ms = shown.ends_with("ms") || (shown.ends_with(" s") && v.abs() >= 1000.0);
    Some(match t[end..].trim().to_lowercase().as_str() {
        "k" | "khz" => n * 1000.0,
        "s" if in_ms => n * 1000.0,
        _ => n,
    })
}

/// A number you drag, or click and type. `scale` is the change per pixel.
#[allow(clippy::too_many_arguments)]
pub fn number(ui: &mut Ui, r: Rect, id: Id, v: f32, range: (f32, f32), def: f32, scale: f32, shown: &str, name: &str) -> (Response, Option<f32>) {
    let key = id.with("typing");
    let typing: Option<String> = ui.data(|d| d.get_temp(key));
    let c = pal();
    if let Some(mut buf) = typing {
        let first = ui.data(|d| d.get_temp::<bool>(id.with("first"))).unwrap_or(false);
        let box_id = id.with("text");
        let resp = field(ui, r, box_id, &mut buf, "");
        if first {
            resp.request_focus();
            select_all(ui, box_id, &buf);
            ui.data_mut(|d| d.insert_temp(id.with("first"), false));
        }
        let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        if !first && (enter || esc || resp.lost_focus()) {
            ui.data_mut(|d| d.remove::<String>(key));
            let n = if buf.trim().starts_with("-inf") { Some(range.0) } else { typed(&buf, shown, v) };
            return (resp, n.filter(|_| !esc).map(|n| n.clamp(range.0, range.1)).filter(|n| (n - v).abs() > 1e-6));
        }
        ui.data_mut(|d| d.insert_temp(key, buf));
        return (resp, None);
    }
    let resp = ui.interact(r, id, Sense::click_and_drag()).on_hover_cursor(CursorIcon::ResizeVertical);
    let rad = r_ctl(r.height());
    fill(ui.painter(), r, rad, c.s0);
    text(ui.painter(), r.shrink2(vec2(4.0, 0.0)), Align2::CENTER_CENTER, shown, f(12.0), c.text);
    edge_for(ui, r, rad, &resp, None);
    let mut out = None;
    if resp.double_clicked() {
        out = Some(def);
    } else if resp.clicked() || (resp.has_focus() && ui.input(|i| i.key_pressed(Key::Enter))) {
        ui.data_mut(|d| {
            d.insert_temp(key, shown.to_string());
            d.insert_temp(id.with("first"), true);
        });
        ui.ctx().request_repaint();
    } else {
        let d = travel(ui, &resp, -resp.drag_delta().y) * scale + key_travel(ui, &resp) * 100.0 * scale;
        if d != 0.0 {
            out = Some((v + d).clamp(range.0, range.1));
        }
    }
    resp.widget_info(|| {
        let mut i = WidgetInfo::slider(true, v as f64, name);
        i.current_text_value = Some(shown.to_string());
        i
    });
    (resp, out.filter(|x| (x - v).abs() > 1e-6))
}

pub fn select_all(ui: &Ui, id: Id, s: &str) {
    let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(s.chars().count()))));
    st.store(ui.ctx(), id);
}

/// An on/off switch.
pub fn switch(ui: &mut Ui, r: Rect, id: Id, on: bool, name: &str) -> Response {
    let c = pal();
    let resp = ui.interact(r, id, Sense::click());
    let t = ui.ctx().animate_bool_with_time(id.with("on"), on, motion(0.12));
    let q = Rect::from_center_size(r.center(), vec2(38.0, 20.0));
    let p = ui.painter();
    fill(p, q, 10.0, mix(c.s1, c.accent, t));
    p.circle_filled(pos2(q.left() + 10.0 + 18.0 * t, q.center().y), 7.0, mix(c.text, ink_on(c.accent), t));
    if resp.has_focus() || resp.hovered() {
        p.rect_stroke(q, cr(10.0), edge(if resp.has_focus() { c.blue } else { c.accent2 }), StrokeKind::Inside);
    }
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, name));
    resp
}

/// A strip you grab to resize the panes on either side. `across` is true for a bar you
/// drag up and down. It only shows once the pointer or the keyboard is on it.
pub fn splitter(ui: &mut Ui, r: Rect, id: Id, across: bool, name: &str) -> Response {
    let resp = ui.interact(r, id, Sense::click_and_drag()).on_hover_cursor(if across { CursorIcon::ResizeVertical } else { CursorIcon::ResizeHorizontal });
    let c = pal();
    let t = ui.ctx().animate_bool_with_time(id.with("hover"), resp.hovered() || resp.dragged() || resp.has_focus(), motion(0.12));
    let long = if across { vec2(56.0, 4.0) } else { vec2(4.0, 56.0) };
    if t > 0.0 {
        fill(ui.painter(), Rect::from_center_size(r.center(), long), 2.0, c.accent.gamma_multiply(t));
    }
    resp.widget_info(|| WidgetInfo::labeled(Role::Splitter, true, name));
    resp
}

/// Tabs: text buttons with the chosen one filled.
pub fn tabs<'a>(ui: &mut Ui, at: Pos2, h: f32, id: Id, items: &[(&'a str, &'a str)], cur: &str) -> (f32, Option<&'a str>) {
    let c = pal();
    let mut x = at.x;
    let mut hit = None;
    for (key, label) in items {
        let on = *key == cur;
        let b = btn(label).quiet().lit(on, c.s1);
        let w = b.wants(ui.painter());
        let r = Rect::from_min_size(pos2(x, at.y), vec2(w, h));
        if b.show(ui, r, id.with(key)).clicked() && !on {
            hit = Some(*key);
        }
        x += w + 2.0;
    }
    (x, hit)
}

/// The panel behind a menu or dialog.
pub fn popup(p: &Painter, r: Rect, radius: f32) {
    let c = pal();
    for i in 0..4 {
        p.rect_filled(r.expand(3.0 + i as f32 * 4.0).translate(vec2(0.0, 4.0)), cr(radius + 6.0 + i as f32 * 3.0), Color32::from_black_alpha(18));
    }
    p.rect(r, cr(radius), c.mantle, edge(c.s1), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_values_keep_their_size() {
        // Opened and left alone, a value stays put.
        assert_eq!(typed("1.5 kHz", "1.5 kHz", 1540.0), None);
        assert_eq!(typed("2.5 kHz", "1.5 kHz", 1540.0), Some(2500.0));
        assert_eq!(typed("2k", "440.0 Hz", 440.0), Some(2000.0));
        assert_eq!(typed("440", "1.5 kHz", 1540.0), Some(440.0));
        assert_eq!(typed("3 s", "2.50 s", 2500.0), Some(3000.0));
        assert_eq!(typed("3 s", "2.50 s", 2.5), Some(3.0));
        assert_eq!(typed("-7 st", "-12 st", -12.0), Some(-7.0));
        assert_eq!(typed("5/16", "4/16", 4.0), Some(5.0));
        assert_eq!(typed("loud", "0.0 dB", 0.0), None);
    }

    #[test]
    fn notes_read_and_type_by_name() {
        for n in 0..128 {
            assert_eq!(note_number(&note_name(n as f32)), Some(n as f32));
        }
        assert_eq!(note_name(60.0), "C3");
        assert_eq!(typed("bb2", "C2", 48.0), Some(58.0));
        assert_eq!(typed("50", "C2", 48.0), Some(50.0));
    }
}
