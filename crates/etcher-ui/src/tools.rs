//! The smaller windows: programs, health check, record, undo history, MIDI controls and the welcome.

use crate::app::{nid, App, HEALTH, HISTORY, LOG, MIDI, MIXER};
use crate::browser::hit;
use crate::devices::{nothing, shown};
use crate::kit;
use crate::model::{Param, Step};
use crate::overlay::{item, line, para, para_h, scroll, Item, Menu};
use crate::theme::{f, fb, ic, pal};
use eframe::egui::{pos2, vec2, Align2, Rect, Ui};
use serde_json::{json, Value};

/// Asks for a page again when its window opens, then every few seconds while it stays open.
fn keep(app: &mut App, ui: &Ui, path: &'static str, every: f64) {
    app.need(path);
    let now = ui.input(|i| i.time);
    let id = nid("keep", path);
    let (asked, seen): (f64, f64) = ui.data(|d| d.get_temp(id)).unwrap_or((-1e9, -1e9));
    let due = now - seen > 1.5 || now - asked > every;
    if due {
        app.ask(path);
    }
    ui.data_mut(|d| d.insert_temp(id, (if due { now } else { asked }, now)));
    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(every.min(1.0)));
}

fn row(r: Rect, y: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(r.left(), r.top() + y), vec2(r.width(), h))
}

// ---- programs ----

/// Where each program plays and which microphone it hears, with its volume.
pub fn apps(app: &mut App, ui: &mut Ui, r: Rect, find: &mut String) {
    let c = pal();
    keep(app, ui, MIXER, 2.0);
    let top = row(r, 0.0, 32.0);
    let b = kit::btn("Windows sound settings").icon(ic::SPEAKER);
    let w = b.wants(ui.painter());
    let q = Rect::from_min_max(pos2(top.right() - w, top.top()), top.max);
    if b.show(ui, q, nid("apps", "windows")).clicked() {
        app.post("/app/open", json!({ "what": "sound" }));
    }
    kit::field(ui, top.with_max_x(q.left() - 8.0), nid("apps", "find"), find, "Search programs");
    let area = r.with_min_y(top.bottom() + 12.0);
    let list = app.programs.clone();
    let list: Vec<_> = list.iter().filter(|p| hit(find, &format!("{} {}", p.name, p.exe))).cloned().collect();
    if list.is_empty() {
        let s = if !app.host_ok {
            "Programs show once Etcher's own devices are running."
        } else if app.programs.is_empty() {
            "Nothing is playing sound. Start something and it shows here."
        } else {
            "No program matches."
        };
        return nothing(ui, area, ic::APP, s);
    }
    let mixer = app.doc(MIXER);
    scroll(ui, area, "apps", |ui, o, w| {
        const H: f32 = 92.0;
        for (i, p) in list.iter().enumerate() {
            let q = Rect::from_min_size(o + vec2(0.0, i as f32 * (H + 8.0)), vec2(w, H));
            if !ui.is_rect_visible(q) {
                continue;
            }
            kit::card(ui.painter(), q);
            let q = q.shrink(12.0);
            crate::browser::icon(ui, Rect::from_min_size(q.min, vec2(28.0, 28.0)), p);
            // Windows keeps a volume for each program on each device: show the one in use.
            let sound = mixer["devices"].as_array().into_iter().flatten().find_map(|d| {
                let a = d["apps"].as_array()?.iter().find(|a| a["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&p.name)))?;
                Some((d["id"].clone(), a.clone()))
            });
            let vw = 200.0;
            let name = Rect::from_min_max(pos2(q.left() + 38.0, q.top()), pos2(q.right() - vw - 12.0, q.top() + 28.0));
            kit::text(ui.painter(), name, Align2::LEFT_CENTER, &p.name, fb(13.5), c.text);
            if let Some((dev, a)) = sound {
                let v = a["volume"].as_f64().unwrap_or(1.0) as f32;
                let muted = a["muted"].as_bool().unwrap_or(false);
                let m = Rect::from_min_size(pos2(q.right() - 30.0, q.top()), vec2(30.0, 28.0));
                let id = format!("app:{}", p.exe);
                let resp = kit::icon(ic::MUTE, "Mute").lit(muted, c.peach).show(ui, m, nid(&id, "mute"));
                kit::help(&resp, || format!("{} {}", if muted { "Unmute" } else { "Mute" }, p.name));
                let body = |v: f32, m: bool| json!({ "device": dev, "key": a["key"], "volume": v, "muted": m });
                if resp.clicked() {
                    app.post("/app/mixer/app", body(v, !muted));
                }
                let bar = Rect::from_min_max(pos2(q.right() - vw, q.top() + 2.0), pos2(m.left() - 8.0, q.top() + 26.0));
                let (_, new) = kit::bar(ui, bar, nid(&id, "volume"), v, 1.0, c.accent, "Volume", &format!("{:.0}%", v * 100.0), false, "Volume");
                if let Some(v) = new {
                    app.client.post_latest("/app/mixer/app", &format!("app:{}", p.exe), body(v.clamp(0.0, 1.0), muted));
                }
            }
            let half = ((q.width() - 12.0) / 2.0).floor();
            for (n, (dir, flow, label, now)) in [("output", "render", "Plays on", &p.output_device), ("input", "capture", "Hears", &p.input_device)].into_iter().enumerate() {
                let d = Rect::from_min_size(pos2(q.left() + n as f32 * (half + 12.0), q.bottom() - 30.0), vec2(half, 30.0));
                kit::text(ui.painter(), d.with_max_x(d.left() + 62.0), Align2::LEFT_CENTER, label, f(12.5), c.dim);
                let shown = app.program_device(now).unwrap_or_else(|| "Windows default".into());
                let resp = kit::drop(ui, d.with_min_x(d.left() + 66.0), nid(&p.exe, dir), &shown, "", label);
                if resp.clicked() {
                    let put = |label: &str, id: Option<String>, on: bool| {
                        let exe = p.exe.clone();
                        item(label, move |a| a.host_post("/program", json!({ "exe": exe, "device_id": id, "direction": dir }))).tick(on)
                    };
                    let mut v = vec![put("Windows default", None, now.is_none()), line()];
                    for own in [true, false] {
                        v.extend(app.devices.devices.iter().filter(|x| x.flow == flow && x.etcher == own && !x.id.starts_with("asio:")).map(|x| {
                            put(&x.name, Some(x.id.clone()), now.as_deref().is_some_and(|n| app.windows_id(n) == x.id)).icon(if own { ic::WAVE } else { ic::SPEAKER })
                        }));
                    }
                    app.menu = Some(Menu::under(resp.rect, v));
                }
            }
        }
        list.len() as f32 * (H + 8.0)
    });
}

// ---- health ----

pub fn health(app: &mut App, ui: &mut Ui, r: Rect) {
    let c = pal();
    keep(app, ui, HEALTH, 3.0);
    let d = app.doc(HEALTH);
    let Some(list) = d["checks"].as_array().filter(|l| !l.is_empty()) else {
        return nothing(ui, r, ic::REFRESH, if app.offline { "The sound engine isn't answering. Etcher keeps trying." } else { "Checking..." });
    };
    let foot = row(r, r.height() - 32.0, 32.0);
    let b = kit::btn("Copy for a report").icon(ic::EDIT);
    let w = b.wants(ui.painter());
    if b.show(ui, foot.with_min_x(foot.right() - w), nid("health", "copy")).clicked() {
        let s: Vec<String> = list.iter().map(|k| format!("[{}] {}: {}", say(k, "grade"), say(k, "title"), say(k, "detail"))).collect();
        ui.ctx().copy_text(s.join("\n"));
        app.toast("Copied", false);
    }
    let bad = list.iter().filter(|k| !matches!(say(k, "grade"), "ok" | "info")).count();
    let s = match bad {
        0 => "Everything looks right".to_string(),
        1 => "1 thing needs a look".into(),
        n => format!("{n} things need a look"),
    };
    kit::text(ui.painter(), foot.with_max_x(foot.right() - w - 12.0), Align2::LEFT_CENTER, &s, fb(13.5), if bad == 0 { c.green } else { c.peach });
    scroll(ui, r.with_max_y(foot.top() - 12.0), "health", |ui, o, w| {
        let mut y = 0.0;
        for k in list {
            let (col, glyph) = match say(k, "grade") {
                "ok" => (c.green, ic::CHECK),
                "info" => (c.blue, ic::INFO),
                "bad" | "error" => (c.red, ic::WARN),
                _ => (c.peach, ic::WARN),
            };
            let h = (14.0 + 20.0 + 4.0 + para_h(ui.painter(), w - 60.0, say(k, "detail"), f(12.5)) + 14.0).ceil();
            let q = Rect::from_min_size(o + vec2(0.0, y), vec2(w, h));
            if ui.is_rect_visible(q) {
                kit::card(ui.painter(), q);
                ui.painter().text(pos2(q.left() + 26.0, q.center().y), Align2::CENTER_CENTER, glyph, f(18.0), col);
                kit::text(ui.painter(), Rect::from_min_size(q.min + vec2(48.0, 14.0), vec2(w - 60.0, 20.0)), Align2::LEFT_CENTER, say(k, "title"), fb(13.5), c.text);
                para(ui.painter(), q.min + vec2(48.0, 38.0), w - 60.0, say(k, "detail"), f(12.5), c.dim);
            }
            y += h + 8.0;
        }
        y
    });
}

fn say<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

// ---- record ----

pub fn log(app: &mut App, ui: &mut Ui, r: Rect, find: &mut String, bad: &mut bool) {
    let c = pal();
    keep(app, ui, LOG, 2.0);
    let top = row(r, 0.0, 32.0);
    let mut x = top.right();
    let mut left = |ui: &Ui, b: &kit::Btn| {
        let w = b.wants(ui.painter());
        x -= w;
        let q = Rect::from_min_size(pos2(x, top.top()), vec2(w, 32.0));
        x -= 8.0;
        q
    };
    let b = kit::btn("Clear").icon(ic::TRASH);
    let q = left(ui, &b);
    if b.show(ui, q, nid("log", "clear")).clicked() {
        app.post("/app/log/clear", json!({}));
        app.ask(LOG);
    }
    let b = kit::btn("Copy").icon(ic::EDIT);
    let q = left(ui, &b);
    let copy = b.show(ui, q, nid("log", "copy")).clicked();
    let b = kit::btn("Problems only").icon(ic::WARN).lit(*bad, c.peach);
    let q = left(ui, &b);
    if b.show(ui, q, nid("log", "bad")).clicked() {
        *bad = !*bad;
    }
    kit::field(ui, top.with_max_x(q.left() - 8.0), nid("log", "find"), find, "Search the record");
    let d = app.doc(LOG);
    let all = d["entries"].as_array().map_or(&[][..], |v| v);
    let list: Vec<&Value> = all.iter().rev().filter(|e| !(*bad && matches!(say(e, "level"), "info" | "debug")) && hit(find, &format!("{} {}", say(e, "area"), say(e, "msg")))).collect();
    if copy {
        let s: Vec<String> = list.iter().rev().map(|e| format!("{} {} {}: {}", clock(e), say(e, "level"), say(e, "area"), say(e, "msg"))).collect();
        ui.ctx().copy_text(s.join("\n"));
        app.toast("Copied", false);
    }
    let area = r.with_min_y(top.bottom() + 12.0);
    if list.is_empty() {
        return nothing(ui, area, ic::CHECK, if all.is_empty() { "Nothing recorded yet." } else if *bad && find.trim().is_empty() { "No problems recorded." } else { "Nothing matches." });
    }
    scroll(ui, area, "log", |ui, o, w| {
        let clip = ui.clip_rect();
        let tw = w - 176.0;
        let mut y = 0.0;
        for e in &list {
            let lines = say(e, "msg");
            // Long lines wrap; short ones, nearly all of them, skip the measuring.
            let h = if (lines.len() as f32) * 8.0 < tw { 26.0 } else { (para_h(ui.painter(), tw, lines, f(12.5)) + 9.0).max(26.0).ceil() };
            let q = Rect::from_min_size(o + vec2(0.0, y), vec2(w, h));
            y += h;
            if !clip.intersects(q) {
                continue;
            }
            let col = match say(e, "level") {
                "error" => c.red,
                "warn" => c.peach,
                _ => c.text,
            };
            let first = q.with_max_y(q.top() + 26.0);
            kit::text(ui.painter(), first.with_max_x(q.left() + 72.0), Align2::LEFT_CENTER, &clock(e), f(12.0), c.dim);
            kit::text(ui.painter(), Rect::from_min_max(pos2(q.left() + 80.0, q.top()), pos2(q.left() + 168.0, first.bottom())), Align2::LEFT_CENTER, say(e, "area"), f(12.0), c.dim);
            para(ui.painter(), pos2(q.left() + 176.0, q.top() + 5.0), tw, lines, f(12.5), col);
        }
        y
    });
}

/// Time since Etcher started, like 1:02:03.
fn clock(e: &Value) -> String {
    let s = e["ms"].as_u64().unwrap_or(0) / 1000;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

// ---- undo history ----

pub fn history(app: &mut App, ui: &mut Ui, r: Rect) {
    let c = pal();
    keep(app, ui, HISTORY, 2.0);
    let d = app.doc(HISTORY);
    let names = |k: &str| -> Vec<String> { d[k].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect() };
    let (back, ahead) = (names("back"), names("ahead"));
    if back.is_empty() && ahead.is_empty() {
        return nothing(ui, r, ic::UNDO, "Nothing to undo yet. Every change you make shows here.");
    }
    kit::text(ui.painter(), row(r, 0.0, 22.0), Align2::LEFT_CENTER, "Click a step to go back or forward to it.", f(12.5), c.dim);
    // Newest at the top: what can be redone, then now, then what can be undone.
    let n = ahead.len();
    let mut jump: Option<(&str, usize)> = None;
    scroll(ui, r.with_min_y(r.top() + 32.0), "history", |ui, o, w| {
        for i in 0..n + 1 + back.len() {
            let q = Rect::from_min_size(o + vec2(0.0, i as f32 * 36.0), vec2(w, 32.0));
            if !ui.is_rect_visible(q) {
                continue;
            }
            let id = nid("history", &i.to_string());
            if i < n {
                let s = &ahead[n - 1 - i];
                if kit::btn(s).icon(ic::REDO).left().quiet().ink(c.dim).show(ui, q, id).clicked() {
                    jump = Some(("/app/redo", n - i));
                }
            } else if i == n {
                kit::btn("Now").icon(ic::RIGHT).left().main(c.accent).show(ui, q, id);
            } else if kit::btn(&back[i - n - 1]).icon(ic::UNDO).left().quiet().show(ui, q, id).clicked() {
                jump = Some(("/app/undo", i - n));
            }
        }
        (n + 1 + back.len()) as f32 * 36.0
    });
    if let Some((path, times)) = jump {
        for _ in 0..times {
            app.post(path, json!({}));
        }
        app.ask(HISTORY);
    }
}

// ---- MIDI ----

fn find_step<'a>(l: &'a [Step], key: &str) -> Option<&'a Step> {
    l.iter().find_map(|s| if s.id == key || s.kind == key || s.name == key { Some(s) } else { find_step(&s.effects, key) })
}

/// What a control moves, in words, and the setting behind it when it has one.
fn target_name(app: &App, t: &Value) -> (String, Option<Param>) {
    let strip = |id: &str| app.ses.strip(id).map_or("A deleted track".to_string(), |_| app.ses.name_of(id).to_string());
    let chain = |id: &str| app.ses.order().iter().find(|s| app.chain_of(s).as_deref() == Some(id)).map_or(id.to_string(), |s| app.ses.name_of(s).to_string());
    let step = |c: &str, e: &str| {
        let ch = app.fx.chain(c)?;
        let s = find_step(&ch.effects, e)?;
        Some((s.title(&app.fx.kinds).to_string(), s.kind.clone()))
    };
    let c = say(t, "chain");
    match say(t, "do") {
        "strip" => {
            let what = match say(t, "what") {
                "mute" => "mute",
                "solo" => "solo",
                "arm" => "record arm",
                _ => "on",
            };
            (format!("{}: {what}", strip(say(t, "strip"))), None)
        }
        "level" => {
            let what = match say(t, "what").strip_prefix("send:") {
                Some(r) => format!("send to {}", strip(r)),
                None => say(t, "what").to_string(),
            };
            (format!("{}: {what}", strip(say(t, "strip"))), None)
        }
        "effect" => (format!("{}: {} on", chain(c), step(c, say(t, "effect")).map_or("a deleted device".into(), |s| s.0)), None),
        "effects" => (format!("{}: {} devices on", chain(c), t["effects"].as_array().map_or(0, |v| v.len())), None),
        "param" => {
            let key = say(t, "param");
            let Some((name, kind)) = step(c, say(t, "effect")) else { return (format!("{}: a deleted device", chain(c)), None) };
            let p = app.fx.kinds.iter().find(|k| k.id == kind).and_then(|k| k.params.iter().find(|p| p.id == key)).cloned();
            (format!("{}: {name}, {}", chain(c), p.as_ref().map_or(key, |p| &p.label)), p)
        }
        "mute" => ("Mute every voice effect".into(), None),
        "bypass" => ("Skip every effect".into(), None),
        "record" => ("Record".into(), None),
        _ => ("Something this version doesn't know".into(), None),
    }
}

fn control_name(m: &Value) -> String {
    let ch = m["channel"].as_u64().unwrap_or(1);
    match (m["cc"].as_u64(), m["note"].as_u64()) {
        (Some(n), _) => format!("Knob {n}, channel {ch}"),
        (_, Some(n)) => format!("Pad {n}, channel {ch}"),
        _ => format!("Channel {ch}"),
    }
}

/// Returns true to close, once the person starts mapping by hand.
pub fn midi(app: &mut App, ui: &mut Ui, r: Rect) -> bool {
    let c = pal();
    keep(app, ui, MIDI, 2.0);
    let d = app.doc(MIDI);
    if d["config"].is_null() {
        nothing(ui, r, ic::REFRESH, if app.offline { "MIDI shows once the sound engine answers." } else { "Looking for controllers..." });
        return false;
    }
    let half = ((r.width() - 16.0) / 2.0).floor();
    for (i, (key, list, label, none)) in [("port", "inputs", "Controller", "None"), ("feedback", "outputs", "Lights on", "None")].into_iter().enumerate() {
        let q = Rect::from_min_size(r.min + vec2(i as f32 * (half + 16.0), 0.0), vec2(half, 32.0));
        kit::text(ui.painter(), q.with_max_x(q.left() + 82.0), Align2::LEFT_CENTER, label, f(13.0), c.dim);
        let now = say(&d["config"], key).to_string();
        let resp = kit::drop(ui, q.with_min_x(q.left() + 88.0), nid("midi", key), if now.is_empty() { none } else { &now }, "", label);
        if resp.clicked() {
            let mut names: Vec<String> = d[list].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
            if !now.is_empty() && !names.contains(&now) {
                names.push(now.clone());
            }
            let put = |s: &str, v: String, on: bool| -> Item {
                item(s, move |a| {
                    let mut cfg = a.doc(MIDI)["config"].clone();
                    cfg[key] = json!(v);
                    a.post(MIDI, cfg);
                })
                .tick(on)
            };
            let mut v = vec![put(none, String::new(), now.is_empty())];
            v.extend(names.iter().map(|n| put(n, n.clone(), *n == now).icon(ic::PIANO)));
            app.menu = Some(Menu::under(resp.rect, v));
        }
    }
    let status = row(r, 40.0, 22.0);
    let last = &d["last"];
    let s = say(&d, "status");
    let mut words = s.chars().next().map(|x| x.to_uppercase().collect::<String>() + &s[x.len_utf8()..]).unwrap_or_default();
    if !last.is_null() {
        words += &format!(". Last moved: {}", control_name(last));
    }
    kit::text(ui.painter(), status, Align2::LEFT_CENTER, &words, f(12.5), c.dim);
    let foot = row(r, r.height() - 32.0, 32.0);
    let b = kit::btn("Add by clicking").icon(ic::PLUS).main(c.accent);
    let w = b.wants(ui.painter());
    let q = foot.with_min_x(foot.right() - w);
    let start = b.show(ui, q, nid("midi", "add"));
    kit::help(&start, || "Everything you can map lights up. Click one, then move a control.".into());
    if start.clicked() {
        app.midi_mode = true;
        return true;
    }
    let map: Vec<Value> = d["config"]["map"].as_array().cloned().unwrap_or_default();
    if let Some((_, l, _)) = &app.learn {
        kit::text(ui.painter(), foot.with_max_x(q.left() - 12.0), Align2::LEFT_CENTER, &format!("Move a control for {l}"), fb(13.0), c.accent);
    } else if !map.is_empty() {
        kit::text(ui.painter(), foot.with_max_x(q.left() - 12.0), Align2::LEFT_CENTER, &format!("{} mapped", map.len()), f(13.0), c.dim);
    }
    let area = Rect::from_min_max(pos2(r.left(), status.bottom() + 10.0), pos2(r.right(), foot.top() - 12.0));
    if map.is_empty() {
        nothing(ui, area, ic::PIANO, "No controls mapped. Press Add by clicking to map one.");
        return false;
    }
    let mut change: Option<(usize, Option<[f32; 2]>)> = None;
    scroll(ui, area, "midi", |ui, o, w| {
        for (i, m) in map.iter().enumerate() {
            let q = Rect::from_min_size(o + vec2(0.0, i as f32 * 52.0), vec2(w, 44.0));
            if !ui.is_rect_visible(q) {
                continue;
            }
            let id = format!("map:{i}");
            kit::card(ui.painter(), q);
            let (name, param) = target_name(app, &m["target"]);
            let r = q.shrink2(vec2(12.0, 7.0));
            let del = r.with_min_x(r.right() - 30.0);
            let b = kit::icon(ic::TRASH, "Remove").quiet().show(ui, del, nid(&id, "remove"));
            kit::help(&b, || format!("Remove {name}"));
            if b.clicked() {
                change = Some((i, None));
            }
            let again = del.translate(vec2(-36.0, 0.0));
            let b = kit::icon(ic::REFRESH, "Learn").quiet().show(ui, again, nid(&id, "again"));
            kit::help(&b, || "Use a different control".into());
            if b.clicked() {
                let (t, label) = (m["target"].clone(), if say(m, "label").is_empty() { name.clone() } else { say(m, "label").to_string() });
                app.midi_edit(move |l| {
                    if i < l.len() {
                        l.remove(i);
                    }
                });
                app.start_learn(t, label);
            }
            let mut end = again.left() - 10.0;
            if let (Some(a), Some(z), Some(full)) = (m["range"][0].as_f64(), m["range"][1].as_f64(), crate::devices::range_of(app, &m["target"])) {
                let (lo, hi) = (full[0].min(full[1]), full[0].max(full[1]));
                let words = |v: f32| param.as_ref().map_or(format!("{v:.2}"), |p| shown(p, v));
                for (k, v, usual) in [(1, z as f32, full[1]), (0, a as f32, full[0])] {
                    let nr = Rect::from_min_size(pos2(end - 84.0, r.top()), vec2(84.0, 30.0));
                    let label = if k == 0 { "Lowest" } else { "Highest" };
                    let (resp, new) = kit::number(ui, nr, nid(&id, label), v, (lo, hi), usual, (hi - lo) / 300.0, &words(v), label);
                    kit::help(&resp, || format!("{label} value this control reaches. Swap the two to turn it around."));
                    if let Some(v) = new {
                        change = Some((i, Some(if k == 0 { [v, z as f32] } else { [a as f32, v] })));
                    }
                    end = nr.left() - 8.0;
                }
            }
            let mid = r.left() + 172.0;
            kit::text(ui.painter(), r.with_max_x(mid - 10.0), Align2::LEFT_CENTER, &control_name(m), fb(13.0), c.accent);
            kit::text(ui.painter(), Rect::from_min_max(pos2(mid, r.top()), pos2(end, r.bottom())), Align2::LEFT_CENTER, &name, f(13.0), c.text);
        }
        map.len() as f32 * 52.0
    });
    if let Some((i, to)) = change {
        let old = map[i].clone();
        app.midi_edit(|l| match to {
            _ if i >= l.len() => {}
            Some(r) => l[i]["range"] = json!(r),
            None => {
                l.remove(i);
            }
        });
        if to.is_none() {
            app.toast_with("Control removed", "Undo", move |a| {
                let old = old.clone();
                a.midi_edit(move |l| l.insert(i.min(l.len()), old));
            });
        }
    }
    false
}

// ---- welcome ----

/// Returns true once the person is ready to start.
pub fn welcome(app: &mut App, ui: &mut Ui, r: Rect) -> bool {
    let c = pal();
    let mut y = para(ui.painter(), r.min, r.width(), "Etcher mixes every sound on your computer. Each track can be its own device in Windows, so you choose what plays where.", f(13.5), c.text) + 18.0;
    let ready = app.host.driver == "ready";
    let steps = [
        (ic::SPEAKER, "Pick your sound", if app.devices.asio_drivers.is_empty() { "Choose where you listen and which microphone you use." } else { "Your audio interface was found. Check it is the right one." }, "Sound settings"),
        (ic::SPEAKER, "Let tracks be Windows devices", if ready { "This is ready. Every new track gets one." } else { "A free, signed add-on. It only needs doing once." }, if ready { "" } else { "Set it up" }),
        (ic::PLUS, "Add a track", "Then pick a program for it, or a microphone.", "Add a track"),
    ];
    for (i, (glyph, title, about, label)) in steps.into_iter().enumerate() {
        let q = row(r, y, 68.0);
        kit::card(ui.painter(), q);
        ui.painter().text(pos2(q.left() + 30.0, q.center().y), Align2::CENTER_CENTER, glyph, f(19.0), c.accent);
        let end = q.right() - 14.0 - 140.0;
        let t = Rect::from_min_max(pos2(q.left() + 58.0, q.top() + 12.0), pos2(end - 10.0, q.bottom() - 12.0));
        kit::text(ui.painter(), t.with_max_y(t.center().y), Align2::LEFT_CENTER, title, fb(13.5), c.text);
        kit::text(ui.painter(), t.with_min_y(t.center().y), Align2::LEFT_CENTER, about, f(12.5), c.dim);
        let b = Rect::from_min_size(pos2(end, q.center().y - 16.0), vec2(140.0, 32.0));
        if label.is_empty() {
            ui.painter().text(b.center(), Align2::CENTER_CENTER, ic::CHECK, f(18.0), c.green);
        } else if kit::btn(label).show(ui, b, nid("welcome", title)).clicked() {
            app.saved.welcomed = true;
            app.save();
            match i {
                0 => app.dialog = Some(crate::overlay::Dialog::settings("sound")),
                1 => crate::settings::setup(app),
                _ => app.add_strip("track"),
            }
            return true;
        }
        y += 80.0;
    }
    let foot = row(r, r.height() - 34.0, 34.0);
    let b = kit::btn("Start mixing").main(c.accent);
    let w = b.wants(ui.painter()).max(140.0);
    let go = b.show(ui, foot.with_min_x(foot.right() - w), nid("welcome", "go")).clicked();
    kit::text(ui.painter(), foot.with_max_x(foot.right() - w - 12.0), Align2::LEFT_CENTER, &format!("{} finds any command.", crate::keys::shown(app, "commands")), f(12.5), c.dim);
    go
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_controls_say_what_they_move() {
        let (app, _) = App::demo();
        let name = app.ses.name_of("mic").to_string();
        assert_eq!(target_name(&app, &json!({"do":"strip","strip":"mic","what":"mute"})).0, format!("{name}: mute"));
        assert_eq!(target_name(&app, &json!({"do":"level","strip":"mic","what":"volume"})).0, format!("{name}: volume"));
        assert!(target_name(&app, &json!({"do":"strip","strip":"gone","what":"mute"})).0.starts_with("A deleted track"));
        assert_eq!(control_name(&json!({"channel":1,"cc":21})), "Knob 21, channel 1");
    }

    #[test]
    fn a_programs_device_is_known_by_either_id() {
        let (app, _) = App::demo();
        let own = app.own_device("obs").unwrap();
        assert_eq!(app.windows_id("obs"), own.endpoint_id);
        assert_eq!(app.windows_id(&own.endpoint_id), own.endpoint_id);
        for id in ["obs", own.endpoint_id.as_str()] {
            assert_eq!(app.program_device(&Some(id.into())), Some(own.name.clone()));
        }
        assert_eq!(app.program_device(&Some("hp".into())), Some("Headphones (USB Audio)".into()));
        assert_eq!(app.program_device(&Some("gone".into())), Some("A device that is gone".into()));
        assert_eq!(app.program_device(&None), None);
    }

    #[test]
    fn record_times_read_as_a_clock() {
        assert_eq!(clock(&json!({"ms": 3_723_000})), "1:02:03");
    }
}
