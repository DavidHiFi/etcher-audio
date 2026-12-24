//! Everything drawn above the window: menus, dialogs, the command list, notices and help.

use crate::app::{nid, App, Do};
use crate::kit;
use crate::theme::{self, f, fb, ic, pal};
use eframe::egui::{self, pos2, vec2, Align2, Area, Color32, Id, Key, Order, Painter, Pos2, Rect, Sense, StrokeKind, Ui};
use std::rc::Rc;

pub struct Toast {
    pub text: String,
    pub bad: bool,
    /// When it goes away. Nought stays until it is dismissed.
    pub until: f64,
    pub action: Option<(String, Do)>,
}

// ---- menus ----

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Act,
    Head,
    Line,
}

#[derive(Clone)]
pub struct Item {
    pub label: String,
    pub glyph: &'static str,
    pub hint: String,
    pub ticked: Option<bool>,
    pub dot: Option<Color32>,
    pub on: bool,
    stay: bool,
    sort: Sort,
    act: Option<Do>,
    sub: Vec<Item>,
}

impl Item {
    fn raw(label: &str, sort: Sort) -> Item {
        Item { label: label.into(), glyph: "", hint: String::new(), ticked: None, dot: None, on: true, stay: false, sort, act: None, sub: vec![] }
    }
    pub fn icon(mut self, g: &'static str) -> Self {
        self.glyph = g;
        self
    }
    pub fn hint(mut self, h: impl Into<String>) -> Self {
        self.hint = h.into();
        self
    }
    pub fn tick(mut self, on: bool) -> Self {
        self.ticked = Some(on);
        self
    }
    pub fn dot(mut self, c: Color32) -> Self {
        self.dot = Some(c);
        self
    }
    pub fn when(mut self, on: bool) -> Self {
        self.on = on;
        self
    }
    /// Keeps the menu open after a click, for lists of switches.
    pub fn stay(mut self) -> Self {
        self.stay = true;
        self
    }
    fn height(&self) -> f32 {
        match self.sort {
            Sort::Act => 28.0,
            Sort::Head => 26.0,
            Sort::Line => 9.0,
        }
    }
    fn live(&self) -> bool {
        self.sort == Sort::Act && self.on
    }
}

pub fn item(label: &str, act: impl Fn(&mut App) + 'static) -> Item {
    Item { act: Some(Rc::new(act)), ..Item::raw(label, Sort::Act) }
}
pub fn head(label: &str) -> Item {
    Item::raw(label, Sort::Head)
}
pub fn line() -> Item {
    Item::raw("", Sort::Line)
}
pub fn more(label: &str, sub: Vec<Item>) -> Item {
    Item { on: !sub.is_empty(), sub, ..Item::raw(label, Sort::Act) }
}

pub struct Menu {
    at: Rect,
    items: Vec<Item>,
    above: Vec<(String, Vec<Item>)>,
    title: String,
    find: String,
    cur: Option<usize>,
    born: f64,
    fresh: bool,
}

impl Menu {
    pub fn under(at: Rect, items: Vec<Item>) -> Menu {
        Menu { at, items, above: vec![], title: String::new(), find: String::new(), cur: None, born: -1.0, fresh: true }
    }
    pub fn at(p: Pos2, items: Vec<Item>) -> Menu {
        Menu::under(Rect::from_min_size(p, vec2(0.0, 0.0)), items)
    }
}

/// Opens a menu where a control was right-clicked.
pub fn on_right(app: &mut App, r: &egui::Response, items: impl FnOnce(&App) -> Vec<Item>) {
    if r.secondary_clicked() {
        let at = r.interact_pointer_pos().unwrap_or(r.rect.center());
        let v = items(app);
        app.menu = Some(Menu::at(at, v));
    }
}

/// Runs `body` on its own full-window layer that catches every click under it.
fn layer<R>(ui: &Ui, win: Rect, id: &str, order: Order, dim: f32, body: impl FnOnce(&mut Ui, bool) -> R) -> R {
    let a = Area::new(nid("layer", id)).order(order).fixed_pos(win.min).constrain(false).fade_in(false).movable(false);
    a.show(ui.ctx(), |ui| {
        ui.set_clip_rect(win);
        let back = ui.allocate_rect(win, Sense::click_and_drag());
        if dim > 0.0 {
            ui.painter().rect_filled(win, 0, Color32::from_black_alpha((dim * 150.0) as u8));
        }
        let out = back.clicked() || back.secondary_clicked() || back.drag_started();
        body(ui, out)
    })
    .inner
}

/// How far an opening has got, 0 to 1.
fn opened(app: &App, ui: &Ui, born: f64) -> f32 {
    let secs = kit::motion(0.16) as f64;
    if secs <= 0.0 || app.still {
        return 1.0;
    }
    let t = ((app.t - born) / secs).clamp(0.0, 1.0) as f32;
    if t < 1.0 {
        ui.ctx().request_repaint();
    }
    1.0 - (1.0 - t).powi(3)
}

fn menu(app: &mut App, ui: &mut Ui, win: Rect) {
    let Some(mut m) = app.menu.take() else { return };
    if m.born < 0.0 {
        m.born = app.t;
    }
    let act = layer(ui, win, "menu", Order::Foreground, 0.0, |ui, out| {
        let o = opened(app, ui, m.born);
        ui.set_opacity(o);
        let c = pal();
        let many = m.items.iter().filter(|i| i.sort == Sort::Act).count() > 12;
        let find = m.find.to_lowercase();
        let shown: Vec<usize> = (0..m.items.len()).filter(|&i| find.is_empty() || (m.items[i].sort == Sort::Act && m.items[i].label.to_lowercase().contains(&find))).collect();

        let p = ui.painter().clone();
        let glyphs = m.items.iter().any(|i| !i.glyph.is_empty() || i.ticked.is_some() || i.dot.is_some());
        let left = if glyphs { 36.0 } else { 14.0 };
        let wide = m.items.iter().map(|i| {
            let hint = if i.hint.is_empty() { 0.0 } else { 24.0 + kit::width(&p, &i.hint, f(12.0)) };
            left + kit::width(&p, &i.label, f(13.0)) + hint + if i.sub.is_empty() { 18.0 } else { 34.0 }
        });
        let w = wide.fold(m.at.width().max(170.0), f32::max).min(460.0).min(win.width() - 24.0).ceil() + 12.0;
        let tops: Vec<f32> = shown.iter().scan(0.0, |y, &i| {
            let t = *y;
            *y += m.items[i].height();
            Some(t)
        }).collect();
        let list = shown.last().map_or(28.0, |&i| tops[tops.len() - 1] + m.items[i].height());
        let extra = if m.above.is_empty() { 0.0 } else { 32.0 } + if many { 36.0 } else { 0.0 };
        let (below, over) = (win.bottom() - m.at.bottom() - 12.0, m.at.top() - win.top() - 12.0);
        let want = list + extra + 12.0;
        let up = want > below && over > below;
        let h = want.min(if up { over } else { below }.max(160.0)).min(win.height() - 16.0);
        let x = m.at.left().min(win.right() - w - 8.0).max(win.left() + 8.0);
        let y = if up { m.at.top() - 4.0 - h } else { (m.at.bottom() + 4.0).min(win.bottom() - 8.0 - h) };
        let r = Rect::from_min_size(pos2(x, y + (1.0 - o) * if up { 6.0 } else { -6.0 }), vec2(w, h));
        ui.interact(r, nid("menu", "body"), Sense::click());
        kit::popup(&p, r, kit::r_card());
        let mut top = r.top() + 6.0;
        let mut act: Option<(Option<Do>, bool)> = out.then_some((None, false));
        let mut back = false;
        if !m.above.is_empty() {
            let b = Rect::from_min_size(pos2(r.left() + 6.0, top), vec2(w - 12.0, 28.0));
            back = kit::btn(&m.title).icon(ic::LEFT).left().quiet().show(ui, b, nid("menu", "back")).clicked();
            top += 32.0;
        }
        if many {
            let b = Rect::from_min_size(pos2(r.left() + 6.0, top), vec2(w - 12.0, 30.0));
            let id = nid("menu", "find");
            let e = kit::field(ui, b, id, &mut m.find, "Search");
            if m.fresh {
                e.request_focus();
            }
            if e.changed() {
                m.cur = None;
            }
            top += 36.0;
        }
        m.fresh = false;

        // Arrow keys move, Enter chooses, Left goes back a level.
        let k = |k| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        let live: Vec<usize> = shown.iter().copied().filter(|&i| m.items[i].live()).collect();
        let at = m.cur.and_then(|c| live.iter().position(|&i| i == c));
        let (down, upk, enter) = (k(Key::ArrowDown), k(Key::ArrowUp), k(Key::Enter));
        if !live.is_empty() {
            if down {
                m.cur = Some(live[at.map_or(0, |a| (a + 1) % live.len())]);
            }
            if upk {
                m.cur = Some(live[at.map_or(live.len() - 1, |a| (a + live.len() - 1) % live.len())]);
            }
        }
        if (m.find.is_empty() && k(Key::ArrowLeft)) && !m.above.is_empty() {
            back = true;
        }
        if k(Key::Escape) {
            act = Some((None, false));
        }
        let mut go = if enter { m.cur.or(if find.is_empty() { None } else { live.first().copied() }) } else { None };

        let area = Rect::from_min_max(pos2(r.left() + 6.0, top), pos2(r.right() - 6.0, r.bottom() - 6.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area).id_salt("menu-list"));
        child.set_clip_rect(area);
        egui::ScrollArea::vertical().id_salt(("menu", m.above.len())).auto_shrink(false).show_viewport(&mut child, |ui, seen| {
            ui.set_height(list);
            let o = ui.max_rect().min;
            for (n, &i) in shown.iter().enumerate() {
                let it = &m.items[i];
                let q = Rect::from_min_size(pos2(area.left(), o.y + tops[n]), vec2(area.width(), it.height()));
                if tops[n] > seen.max.y || tops[n] + it.height() < seen.min.y {
                    continue;
                }
                match it.sort {
                    Sort::Line => {
                        ui.painter().hline(q.x_range().shrink(8.0), q.center().y, egui::Stroke::new(1.0, c.s1));
                        continue;
                    }
                    Sort::Head => {
                        kit::text(ui.painter(), q.shrink2(vec2(8.0, 0.0)), Align2::LEFT_CENTER, &it.label, fb(12.0), c.dim);
                        continue;
                    }
                    Sort::Act => {}
                }
                let e = ui.interact(q, nid("menu-item", &i.to_string()), if it.on { Sense::click() } else { Sense::hover() });
                if e.hovered() && it.on && ui.input(|i| i.pointer.is_moving()) {
                    m.cur = Some(i);
                }
                let chosen = m.cur == Some(i);
                let (p, ink) = (ui.painter(), if it.on { c.text } else { c.off_ink() });
                if chosen {
                    kit::sweep(p, q.shrink2(vec2(0.0, 1.0)), kit::r_row(), 1.0);
                    if down || upk {
                        ui.scroll_to_rect(q, None);
                    }
                }
                let g = pos2(q.left() + 16.0, q.center().y);
                if let Some(d) = it.dot {
                    p.circle_filled(g, 6.0, d);
                    if it.ticked == Some(true) {
                        p.circle_stroke(g, 8.5, theme::edge(c.lavender));
                    }
                } else if it.ticked == Some(true) {
                    p.text(g, Align2::CENTER_CENTER, ic::CHECK, f(13.0), c.accent);
                } else if !it.glyph.is_empty() {
                    p.text(g, Align2::CENTER_CENTER, it.glyph, f(14.0), if it.on { c.accent } else { ink });
                }
                let hw = if it.hint.is_empty() { 0.0 } else { kit::width(p, &it.hint, f(12.0)) + 14.0 };
                let end = q.right() - if it.sub.is_empty() { 8.0 } else { 26.0 };
                kit::text(p, Rect::from_min_max(pos2(q.left() + left - 4.0, q.top()), pos2(end - hw, q.bottom())), Align2::LEFT_CENTER, &it.label, f(13.0), ink);
                if hw > 0.0 {
                    kit::text(p, Rect::from_min_max(pos2(end - hw, q.top()), pos2(end + 1.0, q.bottom())), Align2::RIGHT_CENTER, &it.hint, f(12.0), c.dim);
                }
                if !it.sub.is_empty() {
                    p.text(pos2(q.right() - 14.0, q.center().y), Align2::CENTER_CENTER, ic::RIGHT, f(12.0), c.dim);
                }
                let label = it.label.clone();
                e.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                if e.clicked() {
                    go = Some(i);
                }
            }
            if shown.is_empty() {
                kit::text(ui.painter(), Rect::from_min_size(area.min, vec2(area.width(), 28.0)), Align2::CENTER_CENTER, "Nothing matches", f(13.0), c.dim);
            }
        });

        if back {
            if let Some((t, v)) = m.above.pop() {
                (m.title, m.items, m.find, m.cur, m.fresh) = (t, v, String::new(), None, true);
            }
        } else if let Some(i) = go.filter(|&i| m.items[i].live()) {
            if m.items[i].sub.is_empty() {
                let it = &mut m.items[i];
                act = Some((it.act.clone(), it.stay));
                if it.stay {
                    it.ticked = it.ticked.map(|t| !t);
                }
            } else {
                let (t, sub) = (m.items[i].label.clone(), m.items[i].sub.clone());
                let was = std::mem::replace(&mut m.items, sub);
                m.above.push((std::mem::replace(&mut m.title, t), was));
                (m.find, m.cur, m.fresh) = (String::new(), None, true);
            }
            ui.ctx().request_repaint();
        }
        act
    });
    match act {
        None => app.menu = Some(m),
        Some((d, stay)) => {
            if stay {
                app.menu = Some(m);
            }
            if let Some(d) = d {
                d(app);
            }
            ui.ctx().request_repaint();
        }
    }
}

// ---- dialogs ----

pub type Told = Rc<dyn Fn(&mut App, String)>;

pub enum Dialog {
    Settings { page: String, back: Vec<String>, ahead: Vec<String>, find: String },
    Commands { find: String, cur: usize, fresh: bool },
    Apps { find: String },
    Health,
    Log { find: String, bad: bool },
    History,
    Midi,
    Welcome,
    Confirm { title: String, body: String, label: String, act: Do },
    Ask { title: String, body: String, text: String, label: String, act: Told, fresh: bool },
}

impl Dialog {
    pub fn confirm(title: &str, body: impl Into<String>, label: &str, act: impl Fn(&mut App) + 'static) -> Dialog {
        Dialog::Confirm { title: title.into(), body: body.into(), label: label.into(), act: Rc::new(act) }
    }
    pub fn ask(title: &str, body: &str, text: &str, label: &str, act: impl Fn(&mut App, String) + 'static) -> Dialog {
        Dialog::Ask { title: title.into(), body: body.into(), text: text.into(), label: label.into(), act: Rc::new(act), fresh: true }
    }
    pub fn settings(page: &str) -> Dialog {
        Dialog::Settings { page: page.into(), back: vec![], ahead: vec![], find: String::new() }
    }
    pub fn commands() -> Dialog {
        Dialog::Commands { find: String::new(), cur: 0, fresh: true }
    }
}

/// Text that wraps. Returns its height.
pub fn para(p: &Painter, at: Pos2, w: f32, s: &str, font: egui::FontId, col: Color32) -> f32 {
    let g = p.layout(s.into(), font, col, w);
    let h = g.size().y;
    p.galley(at, g, col);
    h
}
pub fn para_h(p: &Painter, w: f32, s: &str, font: egui::FontId) -> f32 {
    if s.is_empty() { 0.0 } else { p.layout(s.into(), font, Color32::WHITE, w).size().y }
}

/// The dialog's panel, title and close button. Returns where its content goes, and
/// whether it was closed.
fn panel(ui: &mut Ui, r: Rect, glyph: &str, title: &str) -> (Rect, bool) {
    let c = pal();
    ui.interact(r, nid("dialog", "body"), Sense::click());
    kit::popup(ui.painter(), r, kit::r_card());
    let bar = Rect::from_min_size(r.min + vec2(20.0, 14.0), vec2(r.width() - 40.0, 32.0));
    ui.painter().text(bar.left_center(), Align2::LEFT_CENTER, glyph, f(18.0), c.accent);
    kit::text(ui.painter(), Rect::from_min_max(bar.min + vec2(30.0, 0.0), bar.max - vec2(40.0, 0.0)), Align2::LEFT_CENTER, title, fb(17.0), c.text);
    let x = Rect::from_min_size(pos2(bar.right() - 30.0, bar.top() + 1.0), vec2(30.0, 30.0));
    let b = kit::icon(ic::CLOSE, "Close").quiet().show(ui, x, nid("dialog", "close"));
    kit::help(&b, || "Close  (Esc)".into());
    (Rect::from_min_max(pos2(r.left() + 20.0, bar.bottom() + 12.0), r.max - vec2(20.0, 20.0)), b.clicked())
}

/// A scrolling part of a dialog. `body` gets a width and returns the height it used.
pub fn scroll(ui: &mut Ui, r: Rect, salt: &str, body: impl FnOnce(&mut Ui, Pos2, f32) -> f32) {
    scroll_on(ui, r, salt, pal().mantle, body);
}

/// The same on another colour. The bottom fades into it while there is more below.
pub fn scroll_on(ui: &mut Ui, r: Rect, salt: &str, bg: egui::Color32, body: impl FnOnce(&mut Ui, Pos2, f32) -> f32) {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(("scroll", salt)));
    child.set_clip_rect(r.intersect(ui.clip_rect()));
    let out = egui::ScrollArea::vertical().id_salt(salt).auto_shrink(false).show(&mut child, |ui| {
        let o = ui.max_rect().min;
        let h = body(ui, o, r.width() - 14.0);
        ui.allocate_rect(Rect::from_min_size(o, vec2(r.width() - 14.0, h)), Sense::hover());
    });
    if out.state.clamped_offset().y + out.inner_rect.height() < out.content_size.y - 2.0 {
        kit::fade_low(child.painter(), r.with_max_x(r.right() - 14.0), bg);
    }
}

/// A scrolling view whose bar sits in the window's own margin, so nothing in the view moves.
pub fn scroll_view(ui: &mut Ui, r: Rect, salt: &str, body: impl FnOnce(&mut Ui, Pos2, f32) -> f32) {
    let all = r.with_max_x(r.right() + crate::layout::GAP);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(all).id_salt(("scroll", salt)));
    child.set_clip_rect(all.intersect(ui.clip_rect()));
    egui::ScrollArea::vertical().id_salt(salt).auto_shrink(false).show(&mut child, |ui| {
        let o = ui.max_rect().min;
        let h = body(ui, o, r.width());
        ui.allocate_rect(Rect::from_min_size(o, vec2(r.width(), h)), Sense::hover());
    });
}

fn dialog(app: &mut App, ui: &mut Ui, win: Rect) {
    let born = nid("dialog", "born");
    let Some(mut d) = app.dialog.take() else {
        ui.data_mut(|m| m.remove::<f64>(born));
        return;
    };
    let t0 = ui.data_mut(|m| *m.get_temp_mut_or_insert_with(born, || app.t));
    let shut = layer(ui, win, "dialog", Order::Middle, 1.0, |ui, out| {
        let o = opened(app, ui, t0);
        ui.set_opacity(o);
        let room = win.shrink2(vec2(24.0, 24.0));
        let place = |w: f32, h: f32| Rect::from_center_size(room.center() + vec2(0.0, (1.0 - o) * 8.0), vec2(w.min(room.width()), h.min(room.height()))).round_ui_();
        let c = pal();
        let mut shut = out && !matches!(d, Dialog::Welcome);
        let esc = app.menu.is_none() && !crate::settings::catching(ui.ctx()) && !ui.ctx().text_edit_focused() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        match &mut d {
            Dialog::Settings { page, back, ahead, find } => {
                let (r, x) = panel(ui, place(1180.0, 820.0), ic::COG, "Settings");
                shut |= x;
                crate::settings::show(app, ui, r, page, back, ahead, find);
            }
            Dialog::Commands { find, cur, fresh } => {
                let r = place(620.0, 520.0);
                shut |= commands(app, ui, r, find, cur, fresh);
            }
            Dialog::Apps { find } => {
                let (r, x) = panel(ui, place(820.0, 640.0), ic::APP, "Programs making sound");
                shut |= x;
                crate::tools::apps(app, ui, r, find);
            }
            Dialog::Health => {
                let (r, x) = panel(ui, place(760.0, 600.0), ic::CHECK, "Health check");
                shut |= x;
                crate::tools::health(app, ui, r);
            }
            Dialog::Log { find, bad } => {
                let (r, x) = panel(ui, place(940.0, 680.0), ic::INFO, "Record");
                shut |= x;
                crate::tools::log(app, ui, r, find, bad);
            }
            Dialog::History => {
                let (r, x) = panel(ui, place(560.0, 600.0), ic::UNDO, "Undo history");
                shut |= x;
                crate::tools::history(app, ui, r);
            }
            Dialog::Midi => {
                let (r, x) = panel(ui, place(860.0, 640.0), ic::PIANO, "MIDI controls");
                shut |= x | crate::tools::midi(app, ui, r);
            }
            Dialog::Welcome => {
                let (r, x) = panel(ui, place(720.0, 470.0), ic::WAVE, "Welcome to Etcher");
                shut |= x | crate::tools::welcome(app, ui, r);
                if shut || esc {
                    app.saved.welcomed = true;
                }
            }
            Dialog::Confirm { title, body, label, act } => {
                let h = para_h(ui.painter(), 420.0, body, f(13.5));
                let (r, x) = panel(ui, place(460.0, 78.0 + h + 62.0), ic::WARN, title);
                para(ui.painter(), r.min, r.width(), body, f(13.5), c.text);
                shut |= x;
                if buttons(ui, r, label, c.red, true, &mut shut) || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) {
                    shut = true;
                    let a = act.clone();
                    a(app);
                }
            }
            Dialog::Ask { title, body, text, label, act, fresh } => {
                let h = para_h(ui.painter(), 420.0, body, f(13.5));
                let gap = if h > 0.0 { h + 12.0 } else { 0.0 };
                let (r, x) = panel(ui, place(460.0, 78.0 + gap + 32.0 + 62.0), ic::EDIT, title);
                shut |= x;
                if h > 0.0 {
                    para(ui.painter(), r.min, r.width(), body, f(13.5), c.text);
                }
                let id = nid("dialog", "ask");
                let e = kit::field(ui, Rect::from_min_size(r.min + vec2(0.0, gap), vec2(r.width(), 32.0)), id, text, "");
                if std::mem::take(fresh) {
                    e.request_focus();
                    kit::select_all(ui, id, text);
                }
                let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
                shut |= esc;
                let ok = !text.trim().is_empty();
                if (buttons(ui, r, label, c.accent, ok, &mut shut) || enter) && ok {
                    shut = true;
                    let (a, t) = (act.clone(), text.trim().to_string());
                    a(app, t);
                }
            }
        }
        shut || esc
    });
    if !shut && app.dialog.is_none() {
        app.dialog = Some(d);
    } else {
        ui.data_mut(|m| m.remove::<f64>(born));
        ui.ctx().request_repaint();
    }
}

trait Whole {
    fn round_ui_(self) -> Self;
}
impl Whole for Rect {
    fn round_ui_(self) -> Rect {
        Rect::from_min_max(self.min.round(), self.max.round())
    }
}

/// Cancel and the main button, bottom right.
fn buttons(ui: &mut Ui, r: Rect, label: &str, col: Color32, on: bool, shut: &mut bool) -> bool {
    let w = kit::btn(label).wants(ui.painter()).max(96.0);
    let ok = Rect::from_min_size(r.max - vec2(w, 32.0), vec2(w, 32.0));
    let no = Rect::from_min_size(ok.min - vec2(104.0, 0.0), vec2(96.0, 32.0));
    *shut |= kit::btn("Cancel").show(ui, no, nid("dialog", "no")).clicked();
    { let b = kit::btn(label); if on { b.main(col) } else { b } }.enabled(on).show(ui, ok, nid("dialog", "ok")).clicked()
}

fn commands(app: &mut App, ui: &mut Ui, r: Rect, find: &mut String, cur: &mut usize, fresh: &mut bool) -> bool {
    let c = pal();
    ui.interact(r, nid("dialog", "body"), Sense::click());
    kit::popup(ui.painter(), r, kit::r_card());
    let e = kit::field(ui, Rect::from_min_size(r.min + vec2(14.0, 14.0), vec2(r.width() - 28.0, 36.0)), nid("commands", "find"), find, "What do you want to do?");
    if std::mem::take(fresh) {
        e.request_focus();
    }
    if e.changed() {
        *cur = 0;
    }
    let words: Vec<String> = find.to_lowercase().split_whitespace().map(String::from).collect();
    let mut all: Vec<(String, &'static str, String, Do)> = crate::keys::CMDS.iter().map(|k| (k.label.to_string(), k.icon, crate::keys::shown(app, k.id), Rc::new(k.run) as Do)).collect();
    for id in app.ses.order() {
        let name = app.ses.name_of(&id).to_string();
        all.push((format!("Go to {name}"), ic::RIGHT, String::new(), Rc::new(move |a: &mut App| a.pick(&id, false, false))));
    }
    all.retain(|x| words.iter().all(|w| x.0.to_lowercase().contains(w)));
    let (down, up, enter, esc) = ui.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
    if down {
        *cur += 1;
    }
    if up {
        *cur = cur.saturating_sub(1);
    }
    *cur = (*cur).min(all.len().saturating_sub(1));
    let mut go = enter.then_some(*cur);
    let area = Rect::from_min_max(r.min + vec2(14.0, 60.0), r.max - vec2(14.0, 14.0));
    scroll(ui, area, "commands", |ui, o, w| {
        for (i, x) in all.iter().enumerate() {
            let q = Rect::from_min_size(o + vec2(0.0, i as f32 * 34.0), vec2(w, 32.0));
            let e = ui.interact(q, nid("command", &i.to_string()), Sense::click());
            e.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &x.0));
            if e.hovered() && ui.input(|i| i.pointer.is_moving()) {
                *cur = i;
            }
            if e.clicked() {
                go = Some(i);
            }
            if *cur == i && (down || up) {
                ui.scroll_to_rect(q, None);
            }
            if !ui.is_rect_visible(q) {
                continue;
            }
            let p = ui.painter();
            if *cur == i {
                kit::sweep(p, q, kit::r_row(), 1.0);
            }
            p.text(pos2(q.left() + 18.0, q.center().y), Align2::CENTER_CENTER, x.1, f(14.0), c.accent);
            let kw = kit::width(p, &x.2, f(12.0));
            kit::text(p, Rect::from_min_max(q.min + vec2(38.0, 0.0), q.max - vec2(kw + 22.0, 0.0)), Align2::LEFT_CENTER, &x.0, f(13.5), c.text);
            p.text(pos2(q.right() - 12.0, q.center().y), Align2::RIGHT_CENTER, &x.2, f(12.0), c.dim);
        }
        if all.is_empty() {
            kit::text(ui.painter(), Rect::from_min_size(o, vec2(w, 60.0)), Align2::CENTER_CENTER, "Nothing matches. Try fewer letters.", f(13.5), c.dim);
        }
        all.len() as f32 * 34.0
    });
    if let Some(x) = go.and_then(|i| all.get(i)) {
        (x.3)(app);
        return true;
    }
    esc
}

// ---- notices and help ----

fn toasts(app: &mut App, ui: &mut Ui, win: Rect) {
    if app.toasts.is_empty() {
        return;
    }
    let c = pal();
    let mut go: Option<(usize, bool)> = None;
    let mut bottom = app.floor.min(win.bottom() - crate::layout::STATUS_H) - 12.0;
    for i in (0..app.toasts.len()).rev() {
        let t = &app.toasts[i];
        let p = ui.painter();
        let aw = t.action.as_ref().map_or(0.0, |a| kit::btn(&a.0).wants(p).max(56.0) + 8.0);
        let most = (win.width() - 48.0).min(520.0);
        let tw = kit::width(p, &t.text, f(13.0)).min(most - 92.0 - aw).ceil() + 1.0;
        let th = para_h(p, tw, &t.text, f(13.0));
        let size = vec2(tw + 92.0 + aw, (th + 22.0).max(44.0));
        let r = Rect::from_min_size(pos2((win.center().x - size.x / 2.0).round(), (bottom - size.y).round()), size);
        bottom = r.top() - 8.0;
        Area::new(nid("toast", &i.to_string())).order(Order::Foreground).fixed_pos(r.min).constrain(false).fade_in(false).show(ui.ctx(), |ui| {
            ui.set_clip_rect(win);
            ui.allocate_rect(r, Sense::click());
            let p = ui.painter();
            kit::popup(p, r, kit::r_ctl(44.0));
            let (g, gc) = if t.bad { (ic::WARN, c.red) } else { (ic::CHECK, c.green) };
            p.text(pos2(r.left() + 22.0, r.center().y), Align2::CENTER_CENTER, g, f(16.0), gc);
            para(p, pos2(r.left() + 40.0, r.center().y - th / 2.0), tw + 1.0, &t.text, f(13.0), c.text);
            let x = Rect::from_center_size(pos2(r.right() - 24.0, r.center().y), vec2(28.0, 28.0));
            if let Some((label, _)) = &t.action {
                let b = Rect::from_min_size(pos2(x.left() - aw, r.center().y - 14.0), vec2(aw - 8.0, 28.0));
                if kit::btn(label).show(ui, b, nid("toast-do", &i.to_string())).clicked() {
                    go = Some((i, true));
                }
            }
            if kit::icon(ic::CLOSE, "Dismiss").quiet().size(13.0).show(ui, x, nid("toast-x", &i.to_string())).clicked() {
                go = Some((i, false));
            }
        });
    }
    if let Some((i, act)) = go {
        let t = app.toasts.remove(i);
        if let (true, Some((_, d))) = (act, t.action) {
            d(app);
        }
        ui.ctx().request_repaint();
    }
}

fn tip(app: &App, ui: &mut Ui, win: Rect) {
    let Some(s) = kit::take_help() else { return };
    let Some(at) = ui.input(|i| i.pointer.hover_pos()) else { return };
    if app.carry.is_some() || app.menu.is_some() || s.is_empty() || ui.input(|i| i.pointer.any_down()) {
        return;
    }
    let c = pal();
    let w = kit::width(ui.painter(), &s, f(12.5)).min(320.0).ceil() + 1.0;
    let h = para_h(ui.painter(), w, &s, f(12.5));
    let size = vec2(w + 24.0, h + 14.0);
    let x = (at.x + 12.0).min(win.right() - size.x - 6.0).max(win.left() + 6.0);
    // Never under the pointer, or it would take the hover away from the control.
    let y = if at.y + 22.0 + size.y > win.bottom() - 6.0 { at.y - 12.0 - size.y } else { at.y + 22.0 };
    let r = Rect::from_min_size(pos2(x, y).round(), size);
    let p = ui.ctx().layer_painter(egui::LayerId::new(Order::Tooltip, Id::unique("tip")));
    p.rect_filled(r, kit::cr(kit::r_row()), c.mantle);
    p.rect_stroke(r, kit::cr(kit::r_row()), theme::edge(c.s1), StrokeKind::Inside);
    para(&p, r.min + vec2(12.0, 7.0), w + 1.0, &s, f(12.5), c.text);
}

fn carried(app: &App, ui: &Ui) {
    use crate::app::Carry;
    let (Some(k), Some(at)) = (&app.carry, ui.input(|i| i.pointer.hover_pos())) else { return };
    let s = match k {
        Carry::Strip(id) => app.ses.name_of(id).to_string(),
        Carry::Step((chain, path)) => app.fx.chain(chain).and_then(|c| c.at(path)).map(|s| s.title(&app.fx.kinds).to_string()).unwrap_or_default(),
        Carry::Device(s) => s.title(&app.fx.kinds).to_string(),
        Carry::Sound(p) => p.rsplit(['/', '\\']).next().unwrap_or(p).to_string(),
        Carry::Clip(t, n) => app.ses.strip(t).and_then(|s| s.clips.get(*n)).and_then(|c| c.as_ref()).map(|c| c.name.clone()).unwrap_or_default(),
    };
    let c = pal();
    let p = ui.ctx().layer_painter(egui::LayerId::new(Order::Tooltip, Id::unique("carry")));
    let w = kit::width(&p, &s, f(13.0)).min(240.0) + 28.0;
    let r = Rect::from_min_size(at + vec2(14.0, 10.0), vec2(w, 30.0));
    p.rect_filled(r, kit::cr(15.0), c.mantle);
    p.rect_stroke(r, kit::cr(15.0), theme::edge(if app.drop.is_some() { c.lavender } else { c.s1 }), StrokeKind::Inside);
    kit::text(&p, r.shrink2(vec2(13.0, 0.0)), Align2::LEFT_CENTER, &s, f(13.0), c.text);
    ui.ctx().set_cursor_icon(if app.drop.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::NoDrop });
}

pub fn show(app: &mut App, ui: &mut Ui, win: Rect) {
    if !app.saved.welcomed && app.loaded && app.dialog.is_none() && app.menu.is_none() {
        app.dialog = Some(Dialog::Welcome);
    }
    dialog(app, ui, win);
    menu(app, ui, win);
    toasts(app, ui, win);
    carried(app, ui);
    tip(app, ui, win);
}
