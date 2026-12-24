//! Settings: every choice in one place, with a search, a reset for each and a reset for each page.

use crate::app::{nid, App, Saved, SETTINGS};
use crate::browser::hit;
use crate::keys::{chord, keys_of, owner, CMDS};
use crate::kit;
use crate::overlay::{item, para, para_h, scroll, Dialog, Item, Menu};
use crate::theme::{f, fb, ic, pal, parse_colour};
use eframe::egui::{self, pos2, vec2, Align2, Context, Event, Key, PointerButton, Rect, Sense, Ui};
use serde_json::{json, Value};
use std::rc::Rc;

/// (key, name, icon, what it is for)
const PAGES: [(&str, &str, &str, &str); 7] = [
    ("look", "Look", ic::PALETTE, "Colours, text and what shows on each track"),
    ("sound", "Sound", ic::SPEAKER, "Where sound comes in and goes out"),
    ("plugins", "Plug-ins", ic::PLUG, "Where they are found and when they rest"),
    ("start", "Starting up", ic::POWER, "What happens when Etcher opens and closes"),
    ("limits", "Limits", ic::MEMORY, "How much Etcher keeps in memory"),
    ("keys", "Shortcuts", ic::PIANO, "Every key, yours to change"),
    ("about", "About", ic::INFO, "Version, support and where things are kept"),
];

#[derive(Clone, Copy)]
enum Ctl {
    Switch(bool),
    /// (saved as, shown as); the first is the default.
    Pick(&'static [(&'static str, &'static str)]),
    /// smallest, largest, default, change per pixel, unit
    Num(f32, f32, f32, f32, &'static str),
    /// A colour, or the theme's own.
    Tint,
    /// Words to type. The text is the hint.
    Words(&'static str),
    Driver,
    Rate,
    Output,
    /// One of the Ableton themes on this PC.
    Theme,
}

struct Opt {
    /// Starts with "@" when this window keeps it rather than the engine.
    key: &'static str,
    page: &'static str,
    icon: &'static str,
    label: &'static str,
    help: &'static str,
    ctl: Ctl,
}

const fn o(page: &'static str, key: &'static str, icon: &'static str, label: &'static str, help: &'static str, ctl: Ctl) -> Opt {
    Opt { key, page, icon, label, help, ctl }
}

const OPTS: &[Opt] = &[
    o("look", "mode", ic::MOON, "Light or dark", "", Ctl::Pick(&[("dark", "Dark"), ("light", "Light"), ("system", "Same as Windows")])),
    o("look", "dark_theme", ic::PALETTE, "Dark colours", "", Ctl::Pick(&[("mocha", "Mocha"), ("macchiato", "Macchiato"), ("frappe", "Frappé")])),
    o("look", "@ask", ic::PALETTE, "Ableton theme", "Uses the colours of an Ableton theme. You can also drop a theme file on the window.", Ctl::Theme),
    o("look", "accent", ic::DOT, "Main colour", "Used for what is on, chosen or moving.", Ctl::Tint),
    o("look", "accent2", ic::DOT, "Second colour", "The far end of the edge that lights up under the pointer.", Ctl::Tint),
    o("look", "radius", ic::CORNER, "Corners", "", Ctl::Pick(&[("soft", "Soft"), ("sharp", "Square"), ("round", "Round"), ("custom", "My own size")])),
    o("look", "radius_px", ic::CORNER, "Corner size", "Used when Corners is My own size.", Ctl::Num(0.0, 28.0, 12.0, 0.1, "px")),
    o("look", "font", ic::FONT, "Font", "", Ctl::Pick(&[("mono", "FiraCode"), ("sans", "Plain"), ("custom", "One of mine")])),
    o("look", "font_name", ic::FONT, "My font", "The name of a font on this computer. Used when Font is One of mine.", Ctl::Words("Font name")),
    o("look", "scale", ic::SIZE, "Text size", "", Ctl::Num(85.0, 130.0, 100.0, 0.2, "%")),
    o("look", "@zoom", ic::SEARCH, "Size of everything", "Ctrl with plus and minus does this too.", Ctl::Num(0.5, 2.0, 1.0, 0.005, "x")),
    o("look", "reduce_motion", ic::MOTION, "Less movement", "Menus and panels appear at once instead of sliding in.", Ctl::Switch(false)),
    o("look", "toast_len", ic::BELL, "Messages stay for", "", Ctl::Pick(&[("normal", "4 seconds"), ("short", "2.5 seconds"), ("long", "8 seconds")])),
    o("look", "meter_fall", ic::BARS, "Meters fall", "", Ctl::Pick(&[("normal", "Normally"), ("slow", "Slowly"), ("fast", "Quickly")])),
    o("look", "meter_hold", ic::BARS, "Loudest point stays", "", Ctl::Pick(&[("short", "A moment"), ("off", "Not at all"), ("long", "3 seconds"), ("always", "Until I click it")])),
    o("look", "@meter_rate", ic::BARS, "Meter smoothness", "Fewer pictures a second use less of your computer.", Ctl::Pick(&[("screen", "As fast as the screen"), ("60", "60 a second"), ("30", "30 a second")])),
    o("look", "@show.clips", ic::MUSIC, "Show clips", "The pads above each mixer strip.", Ctl::Switch(true)),
    o("look", "@show.io", ic::SPEAKER, "Show audio from and to", "", Ctl::Switch(true)),
    o("look", "@show.sends", ic::SENDS, "Show sends", "", Ctl::Switch(true)),
    o("look", "@show.delay", ic::TIMER, "Show track delay", "A box on each track to hold its sound back a little.", Ctl::Switch(false)),
    o("look", "@show.mixer", ic::TUNE, "Show the mixer", "", Ctl::Switch(true)),
    o("look", "@show.effort", ic::GAUGE, "Show each track's load", "", Ctl::Switch(true)),
    o("look", "@show.fold", ic::EYE, "Keep the mixer in view", "In a short window, the less used rows fold away until there is room again.", Ctl::Switch(true)),
    o("look", "@show.loudness", ic::LOUD, "Show loudness", "How loud the whole mix sounds over three seconds, in LUFS. Streaming sites aim for about -14.", Ctl::Switch(true)),
    o("look", "@show.eq", ic::WAVE, "Show sound behind the EQ", "The live sound moves behind the curve of EQ Eight and EQ Hundred.", Ctl::Switch(true)),
    o("look", "@returns", ic::LOOP, "Show returns", "", Ctl::Switch(true)),
    o("sound", "asio_device", ic::SPEAKER, "Audio interface", "The box your microphone or speakers plug into.", Ctl::Driver),
    o("sound", "asio_sample_rate", ic::WAVE, "Sound quality", "Most games, videos and calls use 48 kHz.", Ctl::Rate),
    o("sound", "@own_devices", ic::SPEAKER, "Own Windows devices", "Each new track appears in Windows sound settings, so any program can play straight into it.", Ctl::Switch(true)),
    o("sound", "@start_engine", ic::POWER, "Start the engine", "When it isn't already running, this window starts it. Your sound keeps going after the window closes.", Ctl::Switch(true)),
    o("sound", "cue_device", ic::HEADPHONES, "Listen on", "Where previews play.", Ctl::Output),
    o("sound", "latency_ms", ic::TIMER, "Windows sound delay", "Raise it if sound crackles. Lower it if sound feels late.", Ctl::Num(3.0, 100.0, 20.0, 0.1, "ms")),
    o("sound", "exclusive_mode", ic::LOCK, "Use devices alone", "Less delay, but other programs can't use the same device.", Ctl::Switch(false)),
    o("sound", "pdc_on", ic::TIMER, "Keep tracks in time", "Holds quick tracks back to match the ones with slow plug-ins. Adds delay to live sound.", Ctl::Switch(false)),
    o("sound", "parallel_mix", ic::CHIP, "Share the work", "Runs tracks side by side on several processor cores.", Ctl::Switch(true)),
    o("sound", "solo_exclusive", ic::HEADPHONES, "One solo at a time", "Hold Ctrl to solo more than one.", Ctl::Switch(false)),
    o("plugins", "plugin_sleep_s", ic::SLEEP, "Rest after", "A plug-in stops using your processor after this much silence. 0 keeps every one awake.", Ctl::Num(0.0, 3600.0, 30.0, 0.5, "s")),
    o("plugins", "plugin_unload_off", ic::POWER, "Unload what is off", "Plug-ins you turn off leave memory, and take a moment to come back.", Ctl::Switch(false)),
    o("plugins", "vst3_system_folders", ic::FOLDER, "Usual folders", "The folders most plug-ins install to.", Ctl::Switch(true)),
    o("plugins", "vst3_custom_on", ic::FOLDER, "Use my VST3 folder", "", Ctl::Switch(false)),
    o("plugins", "vst3_custom_dir", ic::FOLDER, "My VST3 folder", "", Ctl::Words("Paste the folder here")),
    o("plugins", "vst2_custom_on", ic::FOLDER, "Use my VST2 folder", "", Ctl::Switch(false)),
    o("plugins", "vst2_custom_dir", ic::FOLDER, "My VST2 folder", "", Ctl::Words("Paste the folder here")),
    o("start", "start_with_windows", ic::POWER, "Start with Windows", "", Ctl::Switch(false)),
    o("start", "start_routing", ic::PLAY, "Sound on at start", "", Ctl::Switch(false)),
    o("start", "start_hidden", ic::DOWN, "Start in the tray", "", Ctl::Switch(false)),
    o("start", "close_to_tray", ic::CLOSE, "Stay on when closed", "Closing the window leaves your sound going. Quit from the tray.", Ctl::Switch(true)),
    o("start", "minimize_to_tray", ic::DOWN, "Minimise to the tray", "", Ctl::Switch(false)),
    o("start", "autosave", ic::SAVE, "Save by itself", "", Ctl::Switch(false)),
    o("start", "tempo_bpm", ic::TEMPO, "Tempo of a new set", "", Ctl::Num(30.0, 300.0, 120.0, 0.25, "BPM")),
    o("limits", "undo_depth", ic::UNDO, "Steps you can undo", "", Ctl::Num(1.0, 500.0, 100.0, 1.0, "")),
    o("limits", "plugin_cap", ic::PLUG, "Most plug-ins in one set", "", Ctl::Num(10.0, 2000.0, 200.0, 2.0, "")),
    o("limits", "beat_repeat_history_ms", ic::LOOP, "Beat repeat remembers", "", Ctl::Num(1000.0, 10000.0, 2500.0, 20.0, "ms")),
    o("limits", "looper_max_ms", ic::LOOP, "Longest loop", "The most a looper can hold.", Ctl::Num(1000.0, 120000.0, 20000.0, 200.0, "ms")),
];

impl Opt {
    fn def(&self, own: &Value) -> Value {
        if let Some(k) = self.key.strip_prefix('@') {
            return at(own, k).clone();
        }
        match self.ctl {
            Ctl::Switch(b) => json!(b),
            Ctl::Pick(l) => json!(l[0].0),
            Ctl::Num(_, _, d, ..) => json!(d as i64),
            Ctl::Tint => json!("theme"),
            Ctl::Rate => json!(0),
            _ => json!(""),
        }
    }
    fn now(&self, app: &App, mine: &Value) -> Value {
        match self.key.strip_prefix('@') {
            Some(k) => at(mine, k).clone(),
            None => app.setting(self.key),
        }
    }
}

fn at<'a>(v: &'a Value, key: &str) -> &'a Value {
    key.split('.').fold(v, |v, k| &v[k])
}
fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-4,
        _ => a == b,
    }
}

pub fn set(app: &mut App, key: &str, v: Value) {
    let Some(k) = key.strip_prefix('@') else { return app.change(key, v) };
    let mut all = json!(app.saved);
    let slot = k.split('.').fold(&mut all, |v, k| &mut v[k]);
    *slot = v;
    if let Ok(s) = serde_json::from_value::<Saved>(all) {
        app.saved = s;
        app.save();
    }
}

fn go(page: &mut String, back: &mut Vec<String>, ahead: &mut Vec<String>, to: &str) {
    if page != to {
        back.push(std::mem::replace(page, to.into()));
        ahead.clear();
    }
}

pub fn show(app: &mut App, ui: &mut Ui, r: Rect, page: &mut String, back: &mut Vec<String>, ahead: &mut Vec<String>, find: &mut String) {
    let c = pal();
    app.need(SETTINGS);
    if !PAGES.iter().any(|p| p.0 == page) {
        *page = "look".into();
    }
    // Back and forward: buttons, the mouse's side buttons, Alt with the arrows.
    let (mut prev, mut next) = (false, false);
    if app.menu.is_none() && !catching(ui.ctx()) {
        ui.input(|i| {
            for e in &i.events {
                match e {
                    Event::PointerButton { button: PointerButton::Extra1, pressed: true, .. } => prev = true,
                    Event::PointerButton { button: PointerButton::Extra2, pressed: true, .. } => next = true,
                    Event::Key { key: Key::ArrowLeft, pressed: true, modifiers, .. } if modifiers.alt => prev = true,
                    Event::Key { key: Key::ArrowRight, pressed: true, modifiers, .. } if modifiers.alt => next = true,
                    _ => {}
                }
            }
        });
    }
    let nav = 184.0;
    for (i, (key, name, icon, about)) in PAGES.iter().enumerate() {
        let q = Rect::from_min_size(r.min + vec2(0.0, i as f32 * 40.0), vec2(nav, 32.0));
        let on = page == key && find.trim().is_empty();
        let mut b = kit::btn(name).icon(icon).left();
        b = if on { b } else { b.quiet() }.lit(on, c.accent);
        let resp = b.show(ui, q, nid("settings-page", key));
        kit::help(&resp, || about.to_string());
        if resp.clicked() {
            find.clear();
            go(page, back, ahead, key);
        }
    }
    let body = r.with_min_x(r.left() + nav + 20.0);
    let top = body.with_max_y(body.top() + 32.0);
    let sq = |x: f32| Rect::from_min_size(pos2(x, top.top()), vec2(32.0, 32.0));
    let b = kit::icon(ic::LEFT, "Back").enabled(!back.is_empty()).show(ui, sq(top.left()), nid("settings", "back"));
    kit::help(&b, || "Back (Alt+Left)".into());
    prev |= b.clicked();
    let b = kit::icon(ic::RIGHT, "Forward").enabled(!ahead.is_empty()).show(ui, sq(top.left() + 40.0), nid("settings", "ahead"));
    kit::help(&b, || "Forward (Alt+Right)".into());
    next |= b.clicked();
    if prev {
        if let Some(p) = back.pop() {
            ahead.push(std::mem::replace(page, p));
            find.clear();
        }
    } else if next {
        if let Some(p) = ahead.pop() {
            back.push(std::mem::replace(page, p));
            find.clear();
        }
    }
    let (_, name, _, about) = PAGES.iter().find(|p| p.0 == page).copied().unwrap();
    let searching = !find.trim().is_empty();
    let reset = kit::btn("Reset page").icon(ic::REFRESH);
    let rw = reset.wants(ui.painter());
    let can = !searching && page != "about";
    let rr = Rect::from_min_size(pos2(top.right() - rw, top.top()), vec2(rw, 32.0));
    if can && reset.show(ui, rr, nid("settings", "reset")).clicked() {
        reset_page(app, page);
    }
    let fr = Rect::from_min_max(pos2(rr.left() - 8.0 - 220.0_f32.min(top.width() * 0.32), top.top()), pos2(rr.left() - 8.0, top.bottom()));
    kit::field(ui, fr, nid("settings", "find"), find, "Search settings");
    let title = Rect::from_min_max(pos2(top.left() + 88.0, top.top()), pos2(fr.left() - 12.0, top.bottom()));
    kit::text(ui.painter(), title, Align2::LEFT_CENTER, if searching { "Found" } else { name }, fb(16.0), c.text);
    let area = body.with_min_y(top.bottom() + 14.0);
    if app.doc(SETTINGS)["settings"].is_null() {
        return crate::devices::nothing(ui, area, ic::REFRESH, if app.offline { "Settings show once the sound engine answers." } else { "Getting your settings..." });
    }
    let salt = if searching { "found".to_string() } else { format!("set-{page}") };
    scroll(ui, area, &salt, |ui, o, w| {
        let mut y = 0.0;
        if !searching {
            y += para(ui.painter(), o, w, about, f(13.0), c.dim) + 14.0;
        }
        let list: Vec<&Opt> = OPTS.iter().filter(|x| if searching { hit(find, &format!("{} {}", x.label, x.help)) } else { x.page == page.as_str() }).collect();
        if !searching && page == "sound" {
            y += driver_card(app, ui, o + vec2(0.0, y), w) + 12.0;
        }
        y += cards(app, ui, o + vec2(0.0, y), w, &list);
        let keys: Vec<usize> = (0..CMDS.len()).filter(|&i| if searching { hit(find, CMDS[i].label) } else { page == "keys" }).collect();
        if !keys.is_empty() {
            y += if searching && !list.is_empty() { 12.0 } else { 0.0 };
            y += key_list(app, ui, o + vec2(0.0, y), w, &keys, !searching);
        }
        match page.as_str() {
            _ if searching => {
                if list.is_empty() && keys.is_empty() {
                    crate::devices::nothing(ui, Rect::from_min_size(o, vec2(w, 160.0)), ic::SEARCH, "No setting matches.");
                    y = 160.0;
                }
            }
            "plugins" => y += plugin_foot(app, ui, o + vec2(0.0, y + 12.0), w) + 12.0,
            "about" => y += about_page(app, ui, o + vec2(0.0, y), w),
            _ => {}
        }
        y + 8.0
    });
}

fn put_back(app: &mut App, old: &[(&'static str, Value)]) {
    for (k, v) in old {
        set(app, k, v.clone());
    }
}

fn reset_page(app: &mut App, page: &str) {
    if page == "keys" {
        let old = std::mem::take(&mut app.saved.keys);
        app.save();
        return app.toast_with("Every shortcut is back to usual", "Undo", move |a| {
            a.saved.keys = old.clone();
            a.save();
        });
    }
    let (own, mine) = (json!(Saved::default()), json!(app.saved));
    let mut old = vec![];
    for x in OPTS.iter().filter(|x| x.page == page) {
        let (d, n) = (x.def(&own), x.now(app, &mine));
        if !same(&d, &n) {
            old.push((x.key, n));
            set(app, x.key, d);
        }
    }
    if old.is_empty() {
        return app.toast("This page is already as it came", false);
    }
    app.toast_with("This page is back to usual", "Undo", move |a| put_back(a, &old));
}

/// A grid of cards that fills the width. Cards in one row share a height.
fn cards(app: &mut App, ui: &mut Ui, o: egui::Pos2, w: f32, list: &[&Opt]) -> f32 {
    let (own, mine) = (json!(Saved::default()), json!(app.saved));
    let n = ((w + 12.0) / 292.0).floor().clamp(1.0, 4.0) as usize;
    let cw = ((w - 12.0 * (n as f32 - 1.0)) / n as f32).floor();
    let mut y = 0.0;
    for row in list.chunks(n) {
        let tall = |x: &Opt| {
            let help = para_h(ui.painter(), cw - 28.0, x.help, f(12.5));
            14.0 + 26.0 + if help > 0.0 { help + 6.0 } else { 0.0 } + if matches!(x.ctl, Ctl::Switch(_)) { 0.0 } else { 40.0 } + 14.0
        };
        let h = row.iter().map(|x| tall(x)).fold(0.0, f32::max).ceil();
        for (i, x) in row.iter().enumerate() {
            let q = Rect::from_min_size(o + vec2(i as f32 * (cw + 12.0), y), vec2(cw, h));
            if ui.is_rect_visible(q) {
                card(app, ui, q, x, &own, &mine);
            }
        }
        y += h + 12.0;
    }
    (y - 12.0).max(0.0)
}

fn card(app: &mut App, ui: &mut Ui, r: Rect, x: &Opt, own: &Value, mine: &Value) {
    let c = pal();
    let (now, def) = (x.now(app, mine), x.def(own));
    kit::card(ui.painter(), r);
    let r = r.shrink(14.0);
    let line = r.with_max_y(r.top() + 26.0);
    ui.painter().text(pos2(line.left() + 9.0, line.center().y), Align2::CENTER_CENTER, x.icon, f(15.0), c.accent);
    let id = nid("set", x.key);
    let mut right = line.right();
    if let Ctl::Switch(_) = x.ctl {
        let q = Rect::from_min_size(pos2(right - 42.0, line.top() + 2.0), vec2(42.0, 22.0));
        let on = now.as_bool().unwrap_or(false);
        if kit::switch(ui, q, id, on, x.label).clicked() {
            set(app, x.key, json!(!on));
        }
        right = q.left() - 6.0;
    }
    if !now.is_null() && !same(&now, &def) {
        let q = Rect::from_min_size(pos2(right - 26.0, line.top()), vec2(26.0, 26.0));
        let b = kit::icon(ic::REFRESH, "Reset").quiet().size(13.0).show(ui, q, id.with("reset"));
        kit::help(&b, || format!("Put {} back to usual", x.label.to_lowercase()));
        if b.clicked() {
            set(app, x.key, def.clone());
        }
        right = q.left() - 4.0;
    }
    kit::text(ui.painter(), Rect::from_min_max(pos2(line.left() + 26.0, line.top()), pos2(right, line.bottom())), Align2::LEFT_CENTER, x.label, fb(13.5), c.text);
    if !x.help.is_empty() {
        para(ui.painter(), pos2(r.left(), line.bottom() + 4.0), r.width(), x.help, f(12.5), c.dim);
    }
    let q = r.with_min_y(r.bottom() - 30.0);
    let text = now.as_str().unwrap_or("").to_string();
    match x.ctl {
        Ctl::Switch(_) => {}
        Ctl::Pick(l) => {
            let shown = l.iter().find(|p| p.0 == text).map_or(text.as_str(), |p| p.1);
            let resp = kit::drop(ui, q, id, shown, "Choose", x.label);
            pick(app, &resp, || l.iter().map(|&(k, n)| choose(x.key, n, json!(k), text == k)).collect());
        }
        Ctl::Num(lo, hi, d, per, unit) => {
            let v = now.as_f64().unwrap_or(d as f64) as f32;
            let whole = hi > 4.0;
            let s = if unit == "ms" && v >= 1000.0 {
                let t = format!("{:.2}", v / 1000.0);
                format!("{} s", t.trim_end_matches('0').trim_end_matches('.'))
            } else {
                // Written as on the devices: 42% and 1.00x stand together, 12 px does not.
                let gap = if matches!(unit, "%" | "x") { "" } else { " " };
                if whole { format!("{v:.0}{gap}{unit}") } else { format!("{v:.2}{gap}{unit}") }
            };
            let (resp, new) = kit::number(ui, q, id, v, (lo, hi), d, per, s.trim(), x.label);
            kit::help(&resp, || "Drag up or down, or click to type.".into());
            // Slow drags add up here, because the setting itself is a whole number.
            let part = id.with("part");
            if let Some(n) = new {
                let left: f32 = ui.data(|m| m.get_temp(part)).unwrap_or(0.0);
                let n = (n + if resp.dragged() { left } else { 0.0 }).clamp(lo, hi);
                let to = if whole { n.round() } else { (n * 100.0).round() / 100.0 };
                ui.data_mut(|m| m.insert_temp(part, n - to));
                if to != v {
                    set(app, x.key, if whole { json!(to as i64) } else { json!(to) });
                }
            }
        }
        Ctl::Tint => {
            let own = text.is_empty() || text == "theme";
            let name = crate::theme::STRIP_COLOURS.iter().find(|k| k.0 == text).map_or(text.as_str(), |k| k.1);
            let resp = kit::drop(ui, q, id, if own { "The theme's own" } else { name }, "", x.label);
            let col = if x.key == "accent" { c.accent } else { c.accent2 };
            ui.painter().circle_filled(pos2(q.right() - 34.0, q.center().y), 6.0, col);
            pick(app, &resp, || {
                let mut v = vec![choose(x.key, "The theme's own", json!("theme"), own)];
                v.extend(crate::theme::STRIP_COLOURS.iter().filter(|k| parse_colour(k.0).is_some()).map(|&(k, n)| choose(x.key, n, json!(k), text == k).dot(parse_colour(k).unwrap())));
                let key = x.key;
                let from = if text.starts_with('#') { text.clone() } else { "#89b4fa".into() };
                v.push(item("My own...", move |a| {
                    a.dialog = Some(Dialog::ask("Choose a colour", "Type a colour code, like #89b4fa.", &from, "Use it", move |a, s| match parse_colour(s.trim()) {
                        Some(_) => a.change(key, json!(s.trim())),
                        None => a.toast("That is not a colour code. Try something like #89b4fa.", true),
                    }))
                }));
                v
            });
        }
        Ctl::Words(hint) => {
            let edit = id.with("edit");
            let mut s: String = ui.data(|m| m.get_temp(edit)).unwrap_or(text.clone());
            let resp = kit::field(ui, q, id, &mut s, hint);
            if resp.has_focus() {
                ui.data_mut(|m| m.insert_temp(edit, s.clone()));
            } else {
                ui.data_mut(|m| m.remove::<String>(edit));
            }
            if resp.lost_focus() && s != text && !ui.input(|i| i.key_pressed(Key::Escape)) {
                set(app, x.key, json!(s.trim().trim_matches('"')));
            }
        }
        Ctl::Driver => {
            let shown = if text.is_empty() { app.devices.asio_device.clone() } else { text.clone() };
            let resp = kit::drop(ui, q, id, &shown, "None found", x.label);
            let list = app.devices.clone();
            pick(app, &resp, || {
                let mut v = vec![choose(x.key, "First one found", json!(""), text.is_empty())];
                v.extend(list.asio_drivers.iter().map(|d| choose(x.key, d, json!(d), *d == text).icon(ic::SPEAKER)));
                v
            });
        }
        Ctl::Theme => {
            let shown = std::path::Path::new(&text).file_stem().map_or("Off".into(), |s| s.to_string_lossy().into_owned());
            let resp = kit::drop(ui, q, id, &shown, "", x.label);
            pick(app, &resp, || {
                let mut v = vec![choose(x.key, "Off", json!(""), text.is_empty())];
                v.extend(crate::theme::ask_files().into_iter().map(|(name, file)| {
                    let file = file.to_string_lossy().into_owned();
                    let on = file == text;
                    let it = item(&name, move |a: &mut App| a.wear(&file));
                    it.tick(on)
                }));
                v
            });
        }
        Ctl::Rate => {
            let hz = now.as_i64().unwrap_or(0);
            let say = |v: i64| if v == 0 { "Same as the interface".to_string() } else { format!("{} kHz", v as f32 / 1000.0) };
            let resp = kit::drop(ui, q, id, &say(hz), "", x.label);
            pick(app, &resp, || [0, 44100, 48000, 88200, 96000, 192000].iter().map(|&v| choose(x.key, &say(v), json!(v), v == hz)).collect());
        }
        Ctl::Output => {
            let resp = kit::drop(ui, q, id, if text.is_empty() { "Same as main" } else { &text }, "", x.label);
            let list = app.devices.clone();
            pick(app, &resp, || {
                let mut v = vec![choose(x.key, "Same as main", json!(""), text.is_empty())];
                v.extend(list.devices.iter().filter(|d| d.flow == "render").map(|d| choose(x.key, &d.name, json!(d.name), d.name == text).icon(ic::SPEAKER)));
                v
            });
        }
    }
}

fn choose(key: &'static str, label: &str, v: Value, on: bool) -> Item {
    item(label, move |a| set(a, key, v.clone())).tick(on)
}
fn pick(app: &mut App, resp: &egui::Response, items: impl FnOnce() -> Vec<Item>) {
    if resp.clicked() {
        app.menu = Some(Menu::under(resp.rect, items()));
    }
}

/// Whether Etcher can make its own Windows devices, and the button that sets it up.
fn driver_card(app: &mut App, ui: &mut Ui, o: egui::Pos2, w: f32) -> f32 {
    let c = pal();
    let host = app.host.clone();
    let (col, glyph, title, about, button) = match host.driver.as_str() {
        _ if !app.host_ok => (c.accent, ic::SPEAKER, "Let every track be a Windows device", "A free, signed add-on lets programs play straight into a track. It is off right now, and tracks still work with your existing devices.", "Set it up"),
        _ if host.setup.is_some() => (c.accent, ic::REFRESH, "Setting up", "This takes a few seconds. USB devices stop for a moment and come back.", ""),
        "ready" => (c.green, ic::CHECK, "Etcher's own devices are ready", "Each track can be a device in Windows. Pick it in any program's sound settings.", ""),
        "restart" => (c.yellow, ic::REFRESH, "Restart Windows to finish", "Etcher's own devices work after the next restart.", ""),
        _ if host.error.is_some() => (c.peach, ic::WARN, "That didn't work", host.error.as_deref().unwrap_or_default(), "Try again"),
        _ => (c.accent, ic::SPEAKER, "Let every track be a Windows device", "A free, signed add-on lets programs play straight into a track. It only needs doing once.", "Set it up"),
    };
    let bw = if button.is_empty() { 0.0 } else { 120.0 };
    let tw = w - 56.0 - 14.0 - bw;
    let h = (14.0 + 22.0 + 4.0 + para_h(ui.painter(), tw, about, f(12.5)) + 14.0).ceil();
    let r = Rect::from_min_size(o, vec2(w, h));
    kit::card(ui.painter(), r);
    ui.painter().text(pos2(r.left() + 30.0, r.center().y), Align2::CENTER_CENTER, glyph, f(20.0), col);
    kit::text(ui.painter(), Rect::from_min_size(r.min + vec2(56.0, 14.0), vec2(tw, 22.0)), Align2::LEFT_CENTER, title, fb(13.5), c.text);
    para(ui.painter(), r.min + vec2(56.0, 40.0), tw, about, f(12.5), c.dim);
    if !button.is_empty() {
        let q = Rect::from_center_size(pos2(r.right() - 14.0 - 53.0, r.center().y), vec2(106.0, 32.0));
        if kit::btn(button).show(ui, q, nid("settings", "driver")).clicked() {
            setup(app);
        }
    }
    h
}

pub fn setup(app: &mut App) {
    app.dialog = Some(Dialog::confirm(
        "Set up Etcher's own devices?",
        "Windows asks for permission once. Everything plugged into USB, like your mouse, headset and drives, stops for a few seconds and comes back. Save your work first, and don't do this while a file is copying to a USB drive.",
        "Set it up",
        |a| {
            // a running helper already has permission; otherwise it has to be installed first
            a.host_post(if a.host_ok { "/setup" } else { "/install" }, json!({}));
            a.toast(if a.host_ok { "Setting up" } else { "Setting up. Say yes when Windows asks." }, false);
        },
    ));
}

fn plugin_foot(app: &mut App, ui: &mut Ui, o: egui::Pos2, w: f32) -> f32 {
    let c = pal();
    let r = Rect::from_min_size(o, vec2(w, 58.0));
    kit::card(ui.painter(), r);
    let busy = app.plugins.scanning || app.plugins.vst2.scanning;
    let n = app.plugins.plugins.len() + app.plugins.vst2.plugins.len();
    let q = Rect::from_min_size(pos2(r.right() - 14.0 - 124.0, r.top() + 13.0), vec2(124.0, 32.0));
    kit::text(ui.painter(), Rect::from_min_max(pos2(r.left() + 14.0, r.top()), pos2(q.left() - 10.0, r.bottom())), Align2::LEFT_CENTER, &if busy { format!("Looking. {n} plug-ins so far.") } else { format!("{n} plug-ins found") }, f(13.5), c.text);
    if kit::btn("Look again").icon(ic::REFRESH).enabled(!busy).show(ui, q, nid("settings", "rescan")).clicked() {
        app.post("/app/plugins/rescan", json!({}));
    }
    58.0
}

// ---- shortcuts ----

fn catch_id() -> egui::Id {
    nid("settings", "catch")
}
/// True while the next key pressed becomes a shortcut, so Esc doesn't close the page.
pub fn catching(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<String>(catch_id()).is_some())
}

/// Gives a command these keys, taking them off whatever had them.
fn give(app: &mut App, id: &str, keys: &str) {
    let old = app.saved.keys.clone();
    let mut said = String::new();
    if let Some(o) = owner(app, keys).filter(|o| o.id != id) {
        let left: Vec<String> = keys_of(app, o.id).into_iter().filter(|k| k != keys).collect();
        app.saved.keys.insert(o.id.into(), left);
        said = format!("{keys} no longer does {}", o.label.to_lowercase());
    }
    app.saved.keys.insert(id.into(), vec![keys.into()]);
    app.save();
    if !said.is_empty() {
        app.toast_with(&said, "Undo", move |a| {
            a.saved.keys = old.clone();
            a.save();
        });
    }
}

fn key_list(app: &mut App, ui: &mut Ui, o: egui::Pos2, w: f32, list: &[usize], titles: bool) -> f32 {
    let c = pal();
    let id = catch_id();
    if let Some(cmd) = ui.data(|d| d.get_temp::<String>(id)) {
        let ev = ui.input(|i| i.events.clone());
        for e in ev {
            match e {
                Event::Key { key, pressed: true, modifiers, .. } => {
                    if key == Key::Escape {
                    } else if matches!(key, Key::Backspace) && modifiers.is_none() {
                        app.saved.keys.insert(cmd.clone(), vec![]);
                        app.save();
                    } else {
                        give(app, &cmd, &chord(modifiers, key));
                    }
                    ui.data_mut(|d| d.remove::<String>(id));
                    break;
                }
                Event::PointerButton { pressed: true, .. } => ui.data_mut(|d| d.remove::<String>(id)),
                _ => {}
            }
        }
    }
    let n = ((w + 12.0) / 392.0).floor().clamp(1.0, 3.0) as usize;
    let cw = ((w - 12.0 * (n as f32 - 1.0)) / n as f32).floor();
    let mut y = 0.0;
    if titles {
        y += para(ui.painter(), o, w, "Click a shortcut, then press the keys you want. Backspace clears it, Esc leaves it alone.", f(12.5), c.dim) + 12.0;
    }
    let mut i = 0;
    while i < list.len() {
        let g = CMDS[list[i]].group;
        let mut j = i;
        while j < list.len() && CMDS[list[j]].group == g {
            j += 1;
        }
        if titles {
            kit::text(ui.painter(), Rect::from_min_size(o + vec2(0.0, y), vec2(w, 22.0)), Align2::LEFT_CENTER, g, fb(13.5), c.text);
            y += 28.0;
        }
        for (k, &x) in list[i..j].iter().enumerate() {
            let cmd = &CMDS[x];
            let q = Rect::from_min_size(o + vec2((k % n) as f32 * (cw + 12.0), y + (k / n) as f32 * 40.0), vec2(cw, 32.0));
            if !ui.is_rect_visible(q) {
                continue;
            }
            let p = ui.painter();
            p.text(pos2(q.left() + 9.0, q.center().y), Align2::CENTER_CENTER, cmd.icon, f(14.0), c.accent);
            let own = app.saved.keys.contains_key(cmd.id);
            let kr = q.with_min_x(q.right() - 148.0);
            let lr = Rect::from_min_max(pos2(q.left() + 26.0, q.top()), pos2(kr.left() - if own { 36.0 } else { 6.0 }, q.bottom()));
            kit::text(p, lr, Align2::LEFT_CENTER, cmd.label, f(13.0), c.text);
            let wait = ui.data(|d| d.get_temp::<String>(id)).as_deref() == Some(cmd.id);
            let keys = keys_of(app, cmd.id).join(" or ");
            let s = if wait { "Press keys" } else if keys.is_empty() { "None" } else { &keys };
            let resp = kit::btn(s).lit(wait, c.accent).size(12.0).show(ui, kr, nid("key", cmd.id));
            kit::help(&resp, || format!("{}: {s}. Click to change it.", cmd.label));
            if resp.clicked() {
                ui.data_mut(|d| d.insert_temp(id, cmd.id.to_string()));
                resp.surrender_focus();
            }
            if own {
                let b = kit::icon(ic::REFRESH, "Reset").quiet().size(12.0).show(ui, Rect::from_min_size(pos2(kr.left() - 32.0, q.top() + 3.0), vec2(26.0, 26.0)), nid("key-reset", cmd.id));
                kit::help(&b, || "Back to the usual keys".into());
                if b.clicked() {
                    app.saved.keys.remove(cmd.id);
                    app.save();
                }
            }
        }
        y += ((j - i) as f32 / n as f32).ceil() * 40.0 + if titles { 12.0 } else { 0.0 };
        i = j;
    }
    y
}

// ---- about ----

fn about_page(app: &mut App, ui: &mut Ui, o: egui::Pos2, w: f32) -> f32 {
    let c = pal();
    let d: Rc<Value> = app.doc(SETTINGS);
    let r = Rect::from_min_size(o, vec2(w, 116.0));
    kit::card(ui.painter(), r);
    let pic = Rect::from_min_size(r.min + vec2(20.0, 22.0), vec2(72.0, 72.0));
    let key = nid("about", "owner");
    let tex = ui.data(|d| d.get_temp::<egui::TextureHandle>(key)).or_else(|| {
        let i = crate::browser::from_png(include_bytes!("../assets/owner.png"))?;
        let t = ui.ctx().load_texture("owner", i, egui::TextureOptions::LINEAR);
        ui.data_mut(|d| d.insert_temp(key, t.clone()));
        Some(t)
    });
    if let Some(t) = tex {
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter().add(egui::epaint::RectShape::filled(pic, 36.0, egui::Color32::WHITE).with_texture(t.id(), whole));
    }
    let x = pic.right() + 20.0;
    let bw = 176.0;
    let tw = r.right() - 20.0 - bw - 12.0 - x;
    kit::text(ui.painter(), Rect::from_min_size(pos2(x, r.top() + 26.0), vec2(tw, 26.0)), Align2::LEFT_CENTER, "Etcher", fb(20.0), c.text);
    kit::text(ui.painter(), Rect::from_min_size(pos2(x, r.top() + 58.0), vec2(tw, 20.0)), Align2::LEFT_CENTER, &format!("Version {}, made by DavidHiFi", d["version"].as_str().unwrap_or(env!("CARGO_PKG_VERSION"))), f(13.0), c.dim);
    let q = Rect::from_min_size(pos2(r.right() - 20.0 - bw, r.center().y - 17.0), vec2(bw, 34.0));
    if kit::btn("Support on Ko-fi").icon(ic::MUSIC).main(c.accent).show(ui, q, nid("about", "kofi")).clicked() {
        app.post("/app/open", json!({ "what": "kofi" }));
    }
    let mut y = 128.0;
    let links: [(&str, &str, &str, &str); 8] = [
        ("releases", ic::REFRESH, "What's new", "Every version and what changed"),
        ("source", ic::EDIT, "Source code", "Etcher is free and open (GPL 3)"),
        ("issues", ic::WARN, "Report a problem", "Tell me what went wrong"),
        ("session", ic::FOLDER, "Sets folder", "Where your sets are saved"),
        ("recordings", ic::REC, "Recordings folder", "Where recordings go"),
        ("settings", ic::COG, "Settings folder", "Where these choices are kept"),
        ("sound", ic::SPEAKER, "Windows sound settings", "Every device Windows knows"),
        ("", ic::WAVE, "Show the welcome again", "The short start guide"),
    ];
    let n = ((w + 12.0) / 292.0).floor().clamp(1.0, 4.0) as usize;
    let cw = ((w - 12.0 * (n as f32 - 1.0)) / n as f32).floor();
    for (i, (what, glyph, name, about)) in links.into_iter().enumerate() {
        let q = Rect::from_min_size(o + vec2((i % n) as f32 * (cw + 12.0), y + (i / n) as f32 * 72.0), vec2(cw, 60.0));
        let resp = ui.interact(q, nid("about", name), Sense::click());
        kit::card(ui.painter(), q);
        kit::edge_for(ui, q, kit::r_card(), &resp, None);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        ui.painter().text(pos2(q.left() + 24.0, q.center().y), Align2::CENTER_CENTER, glyph, f(17.0), c.accent);
        let t = q.with_min_x(q.left() + 46.0).with_max_x(q.right() - 12.0);
        kit::text(ui.painter(), t.with_max_y(q.center().y + 2.0).with_min_y(q.top() + 8.0), Align2::LEFT_CENTER, name, fb(13.0), c.text);
        kit::text(ui.painter(), t.with_min_y(q.center().y).with_max_y(q.bottom() - 8.0), Align2::LEFT_CENTER, about, f(12.0), c.dim);
        if resp.clicked() {
            if what.is_empty() {
                app.dialog = Some(Dialog::Welcome);
            } else {
                app.post("/app/open", json!({ "what": what }));
            }
        }
    }
    y += (8.0 / n as f32).ceil() * 72.0;
    let s = "Etcher is not made by or connected to Ableton. VST is a trademark of Steinberg Media Technologies.";
    y + para(ui.painter(), o + vec2(0.0, y + 4.0), w, s, f(12.0), c.dim) + 8.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_exists_and_changes() {
        let (mut app, _) = App::demo();
        let (own, mine) = (json!(Saved::default()), json!(app.saved));
        for x in OPTS {
            assert!(!x.now(&app, &mine).is_null(), "{} is not kept anywhere", x.key);
            assert!(!x.def(&own).is_null(), "{} has no default", x.key);
            assert!(PAGES.iter().any(|p| p.0 == x.page));
        }
        set(&mut app, "@show.clips", json!(false));
        assert!(!app.saved.show.clips);
        set(&mut app, "tempo_bpm", json!(90));
        assert_eq!(app.set_num("tempo_bpm", 0.0), 90.0);
        reset_page(&mut app, "look");
        assert!(app.saved.show.clips);
    }

    #[test]
    fn a_shortcut_moves_to_its_new_owner() {
        let (mut app, _) = App::demo();
        let was = keys_of(&app, "save")[0].clone();
        give(&mut app, "health", &was);
        assert_eq!(owner(&app, &was).unwrap().id, "health");
        assert!(!keys_of(&app, "save").contains(&was));
    }
}
