//! The line along the bottom: what is running, and what the pointer is over.

use crate::app::{nid, App};
use crate::kit;
use crate::overlay::{Dialog, Menu};
use crate::theme::{f, ic, pal};
use eframe::egui::{pos2, vec2, Align2, Rect, Ui};

pub fn show(app: &mut App, ui: &mut Ui, r: Rect) {
    let c = pal();
    let mut x = r.right() - 8.0;
    let h = r.height() - 6.0;
    let y = r.top() + 3.0;

    // Right to left: load, delay, dropouts, panels.
    for (id, g, name, on) in [("clip", ic::EDIT, "Clip panel", app.saved.clip), ("devices", ic::DEVICE, "Device panel", app.saved.devices)] {
        x -= 30.0;
        let b = kit::icon(g, name).size(13.0).lit(on, c.accent).show(ui, Rect::from_min_size(pos2(x, y), vec2(30.0, h)), nid("status", id));
        kit::help(&b, || crate::keys::tip(app, id, &format!("Show or hide the {}", name.to_lowercase())));
        if b.clicked() {
            let s = if id == "clip" { &mut app.saved.clip } else { &mut app.saved.devices };
            *s = !*s;
        }
        x -= 6.0;
    }
    let live = app.live.clone();
    let dropouts = live.glitches.heard();
    let bad = dropouts > 0;
    let cost: f32 = app.levels.values().map(|l| l.perf).fold(0.0, f32::max);
    let parts = [
        (format!("Load {:.0}%", (cost * 100.0).min(999.0)), if cost > 0.8 { c.red } else { c.dim }, "The busiest strip's share of the time it has. Over 100% it would crackle."),
        (if live.rate > 0 { format!("{} kHz  {} samples", live.rate as f32 / 1000.0, live.block) } else { "No sound device".into() }, c.dim, "Quality and block size of the sound device"),
        (format!("{:.1} ms", live.delay_ms), c.dim, "Delay from input to output, plug-ins included"),
        (if bad { format!("{dropouts} dropout{}", if dropouts == 1 { "" } else { "s" }) } else { "No dropouts".into() }, if bad { c.peach } else { c.dim }, "Times sound arrived late since the engine started"),
    ];
    for (i, (s, col, about)) in parts.iter().enumerate().filter(|_| !app.offline) {
        let w = kit::width(ui.painter(), s, f(12.0)).ceil() + 18.0;
        if x - w < r.left() + 240.0 {
            break;
        }
        x -= w;
        let q = Rect::from_min_size(pos2(x, y), vec2(w, h));
        let b = kit::btn(s).quiet().ink(*col).size(12.0).show(ui, q, nid("status", &format!("part{i}")));
        kit::help(&b, || about.to_string());
        if b.clicked() {
            app.dialog = Some(Dialog::Health);
        }
    }

    // Left: the state in words, the worst news first.
    let mut text = r;
    text.min.x += 10.0;
    text.max.x = x - 10.0;
    let (g, col, s) = if app.offline {
        (if app.starting { ic::REFRESH } else { ic::WARN }, if app.starting { c.accent } else { c.red }, if app.starting { "Starting the sound engine" } else { "The sound engine is not answering. Trying again." }.to_string())
    } else if let Some((_, label, _)) = &app.learn {
        (ic::PIANO, c.mauve, format!("Press a key or turn a knob for {label}. Esc to stop."))
    } else if app.midi_mode {
        (ic::PIANO, c.mauve, "Click a control, then press a key or turn a knob. Esc when done.".into())
    } else if let Some(e) = &app.error {
        (ic::WARN, c.peach, e.clone())
    } else if !app.running {
        (ic::POWER, c.yellow, "The sound engine is off".into())
    } else if app.recording {
        (ic::REC, c.red, "Recording".into())
    } else if app.plugins.busy() {
        let left = app.plugins.live.iter().chain(&app.plugins.vst2.live).filter(|p| p.loading).count();
        (ic::REFRESH, c.accent, if left > 0 { format!("Loading {left} plug-ins") } else { "Looking for plug-ins".into() })
    } else {
        let n = app.sel.len();
        let what = match (n, app.main_sel()) {
            (1, Some(id)) => app.ses.name_of(id).to_string(),
            (0, _) | (_, None) => "Ready".into(),
            _ => format!("{n} tracks chosen"),
        };
        (ic::CHECK, c.green, what)
    };
    ui.painter().text(pos2(text.left() + 6.0, text.center().y), Align2::CENTER_CENTER, g, f(13.0), col);
    text.min.x += 20.0;
    kit::text(ui.painter(), text, Align2::LEFT_CENTER, &s, f(12.5), c.text);
    let b = ui.interact(text, nid("status", "words"), eframe::egui::Sense::click());
    kit::help(&b, || s.clone());
    if b.clicked() && (app.error.is_some() || app.offline) {
        app.dialog = Some(Dialog::Log { find: String::new(), bad: true });
    }
    if b.secondary_clicked() {
        let v = vec![crate::keys::entry(app, "health"), crate::keys::entry(app, "log")];
        app.menu = Some(Menu::under(b.rect, v));
    }
}
