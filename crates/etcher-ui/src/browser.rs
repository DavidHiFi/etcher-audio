//! The browser: everything that can go on a track, to drag in or double-click.

use crate::app::{nid, App, Carry, FILES};
use crate::devices::nothing;
use crate::kit;
use crate::model::{Kind, PluginInfo, Program, Source, Step};
use crate::overlay::{item, line, more, on_right, Item};
use crate::theme::{f, fb, ic, pal};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Rect, Sense, TextureHandle, Ui};
use serde_json::{json, Value};


const ROW: f32 = 28.0;
const TABS: [(&str, &str); 3] = [("devices", "Devices"), ("sounds", "Sounds"), ("programs", "Programs")];

enum Row {
    /// Opens and closes a group.
    Folder { key: String, label: String, count: usize, deep: usize },
    /// One of the racks saved as files, by its place in `app.racks`.
    Rack { at: usize, deep: usize },
    Device { step: Step, label: String, tag: &'static str, about: String, deep: usize },
}

pub fn plugin_step(p: &PluginInfo, old: bool) -> Step {
    let mut s = Step { kind: if old { "vst2" } else { "plugin" }.into(), on: true, uid: p.uid.clone(), name: p.name.clone(), ..Default::default() };
    if old {
        s.extra.insert("path".into(), json!(p.path));
    }
    if p.is_instrument() {
        s.extra.insert("instrument".into(), json!(true));
    }
    s
}

/// True when every word of the search is somewhere in the text.
pub fn hit(find: &str, text: &str) -> bool {
    let t = text.to_lowercase();
    find.to_lowercase().split_whitespace().all(|w| t.contains(w))
}

fn rows(app: &App) -> Vec<Row> {
    let find = app.query.trim();
    let open = |k: &str| app.saved.open.contains(k);
    let mut v = vec![];
    let built = |k: &crate::model::EffectKind, deep| Row::Device {
        step: Step { kind: k.id.clone(), on: true, ..Default::default() },
        label: k.name.clone(),
        tag: "",
        about: k.about.clone(),
        deep,
    };
    let plugs: Vec<(&PluginInfo, bool)> = app.plugins.plugins.iter().map(|p| (p, false)).chain(app.plugins.vst2.plugins.iter().map(|p| (p, true))).collect();
    let plug = |p: &PluginInfo, old: bool, deep| Row::Device {
        step: plugin_step(p, old),
        label: p.name.clone(),
        tag: if old { "VST2" } else { "" },
        about: p.vendor.clone(),
        deep,
    };
    if !find.is_empty() {
        // Names that start with the search come first.
        let first = find.to_lowercase();
        let mut found: Vec<(bool, String, Row)> = vec![];
        for k in app.fx.kinds.iter().filter(|k| hit(find, &format!("{} {} {}", k.name, k.group, k.about))) {
            found.push((!k.name.to_lowercase().starts_with(&first), k.name.to_lowercase(), built(k, 0)));
        }
        for &(p, old) in plugs.iter().filter(|(p, _)| hit(find, &format!("{} {} {}", p.name, p.vendor, p.category))) {
            found.push((!p.name.to_lowercase().starts_with(&first), p.name.to_lowercase(), plug(p, old, 0)));
        }
        for (at, r) in app.racks.iter().enumerate().filter(|(_, r)| hit(find, &r.name)) {
            found.push((!r.name.to_lowercase().starts_with(&first), r.name.to_lowercase(), Row::Rack { at, deep: 0 }));
        }
        found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        return found.into_iter().map(|x| x.2).collect();
    }
    if app.offline && !app.loaded {
        return v;
    }
    v.push(Row::Folder { key: "racks".into(), label: "Your racks".into(), count: app.racks.len(), deep: 0 });
    if open("racks") {
        v.extend((0..app.racks.len()).map(|at| Row::Rack { at, deep: 1 }));
    }
    v.push(Row::Folder { key: "fx".into(), label: "Built in".into(), count: app.fx.kinds.len(), deep: 0 });
    if open("fx") {
        let mut groups: Vec<&str> = vec![];
        for k in &app.fx.kinds {
            if !groups.contains(&k.group.as_str()) {
                groups.push(&k.group);
            }
        }
        for g in groups {
            let list: Vec<_> = app.fx.kinds.iter().filter(|k| k.group == g).collect();
            let key = format!("fx/{g}");
            let on = open(&key);
            v.push(Row::Folder { key, label: g.into(), count: list.len(), deep: 1 });
            if on {
                v.extend(list.into_iter().map(|k| built(k, 2)));
            }
        }
        v.push(Row::Device {
            step: Step { kind: "group".into(), on: true, name: "Rack".into(), ..Default::default() },
            label: "Empty rack".into(),
            tag: "",
            about: "Holds other devices, with eight knobs for the settings you choose".into(),
            deep: 1,
        });
    }
    for (key, label, want) in [("inst", "Instruments", true), ("plug", "Plug-ins", false)] {
        let list: Vec<_> = plugs.iter().filter(|(p, _)| p.is_instrument() == want).collect();
        if list.is_empty() {
            continue;
        }
        v.push(Row::Folder { key: key.into(), label: label.into(), count: list.len(), deep: 0 });
        if !open(key) {
            continue;
        }
        let maker = |p: &PluginInfo| if p.vendor.trim().is_empty() { "Other".to_string() } else { p.vendor.trim().to_string() };
        let mut makers: Vec<String> = list.iter().map(|(p, _)| maker(p)).collect();
        makers.sort_by_key(|m| m.to_lowercase());
        makers.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        for m in makers {
            let mut own: Vec<_> = list.iter().filter(|(p, _)| maker(p).eq_ignore_ascii_case(&m)).collect();
            own.sort_by_key(|(p, _)| p.name.to_lowercase());
            let k = format!("{key}/{m}");
            let on = open(&k);
            v.push(Row::Folder { key: k, label: m, count: own.len(), deep: 1 });
            if on {
                v.extend(own.into_iter().map(|&&(p, old)| plug(p, old, 2)));
            }
        }
    }
    v
}

pub fn show(app: &mut App, ui: &mut Ui, r: Rect) {
    let c = pal();
    kit::card(ui.painter(), r);
    let r = r.shrink(8.0);
    let tab = TABS.iter().find(|t| t.0 == app.saved.browser_tab).unwrap_or(&TABS[0]).0.to_string();
    let (_, hit) = kit::tabs(ui, r.min, 28.0, nid("browser", "tabs"), &TABS, &tab);
    if let Some(k) = hit {
        app.saved.browser_tab = k.into();
        app.save();
    }
    let find = Rect::from_min_size(r.min + vec2(0.0, 36.0), vec2(r.width(), 28.0));
    let hint = match tab.as_str() { "sounds" => "Search sounds", "programs" => "Search programs", _ => "Search devices" };
    let clear = !app.query.is_empty();
    let fr = if clear { find.with_max_x(find.right() - 32.0) } else { find };
    let mut q = std::mem::take(&mut app.query);
    let resp = kit::field(ui, fr, nid("browser", "find"), &mut q, hint);
    if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        q.clear();
    }
    if clear && kit::icon(ic::CLOSE, "Clear the search").quiet().show(ui, Rect::from_min_size(pos2(find.right() - 28.0, find.top()), vec2(28.0, 28.0)), nid("browser", "clear")).clicked() {
        q.clear();
    }
    app.query = q;
    let foot = Rect::from_min_max(pos2(r.left(), r.bottom() - 22.0), r.max);
    let list = Rect::from_min_max(pos2(r.left(), find.bottom() + 8.0), pos2(r.right(), foot.top() - 6.0));
    let said = match tab.as_str() {
        "sounds" => sounds(app, ui, list),
        "programs" => programs(app, ui, list),
        _ => devices(app, ui, list),
    };
    kit::text(ui.painter(), foot, Align2::LEFT_CENTER, &said, f(12.0), c.dim);
}

/// A list that only draws the rows in view.
pub(crate) fn list(ui: &mut Ui, r: Rect, salt: &str, n: usize, h: f32, mut row: impl FnMut(&mut Ui, usize, Rect)) {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(("list", salt)));
    child.set_clip_rect(r.intersect(ui.clip_rect()));
    child.spacing_mut().item_spacing = vec2(0.0, 0.0);
    egui::ScrollArea::vertical().id_salt(salt).auto_shrink(false).show_rows(&mut child, h, n, |ui, range| {
        for i in range {
            let (q, _) = ui.allocate_exact_size(vec2(r.width() - 12.0, h), Sense::hover());
            row(ui, i, q);
        }
    });
}

/// One row: hover edge, icon, name, and a quiet note on the right.
fn line_row(ui: &mut Ui, q: Rect, id: egui::Id, deep: usize, glyph: &str, tint: Color32, label: &str, note: &str, bold: bool) -> egui::Response {
    let c = pal();
    let q = q.shrink2(vec2(0.0, 1.0));
    let resp = ui.interact(q, id, Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    if resp.hovered() || resp.has_focus() {
        kit::edge_for(ui, q, 8.0, &resp, None);
    }
    let x = q.left() + 8.0 + deep as f32 * 14.0;
    let p = ui.painter();
    p.text(pos2(x + 7.0, q.center().y), Align2::CENTER_CENTER, glyph, f(13.0), tint);
    let nw = if note.is_empty() { 0.0 } else { kit::width(p, note, f(11.0)) + 10.0 };
    kit::text(p, Rect::from_min_max(pos2(q.right() - nw, q.top()), pos2(q.right() - 8.0, q.bottom())), Align2::RIGHT_CENTER, note, f(11.0), c.dim);
    let name = Rect::from_min_max(pos2(x + 22.0, q.top()), pos2(q.right() - nw - 4.0, q.bottom()));
    kit::text(p, name, Align2::LEFT_CENTER, label, if bold { fb(13.0) } else { f(13.0) }, c.text);
    resp
}

fn put(app: &mut App, step: Step) {
    let id = app.main_sel().map(str::to_string).or_else(|| app.ses.shown_tracks().first().map(|(_, s)| s.id.clone()));
    match id {
        Some(id) => app.add_step(&id, step, None),
        None => app.toast("Add a track first", true),
    }
}

/// Adds a saved rack to the chosen track, or the first one.
pub(crate) fn put_rack(app: &mut App, step: &Step) {
    let id = app.main_sel().map(str::to_string).or_else(|| app.ses.shown_tracks().first().map(|(_, s)| s.id.clone()));
    match id {
        Some(id) => crate::racks::add(app, &id, step),
        None => app.toast("Add a track first", true),
    }
}

fn step_items(app: &App, step: &Step) -> Vec<Item> {
    let mut v = vec![];
    if let Some(id) = app.main_sel() {
        let (id, s) = (id.to_string(), step.clone());
        v.push(item(&format!("Add to {}", app.ses.name_of(&id)), move |a| a.add_step(&id, s.clone(), None)).icon(ic::PLUS));
    }
    let to = |id: &str, name: &str| {
        let (id, s) = (id.to_string(), step.clone());
        item(name, move |a| a.add_step(&id, s.clone(), None))
    };
    let mut on: Vec<Item> = app.ses.shown_tracks().iter().map(|(_, s)| to(&s.id, &s.name)).collect();
    on.push(line());
    on.extend(app.ses.returns.iter().map(|s| to(&s.id, &s.name)));
    on.push(to(crate::model::MAIN, "Main"));
    v.push(more("Add to", on).icon(ic::RIGHT));
    v
}

fn devices(app: &mut App, ui: &mut Ui, r: Rect) -> String {
    let c = pal();
    let v = rows(app);
    let busy = app.plugins.busy() || app.plugins.scanning || app.plugins.vst2.scanning;
    if v.is_empty() {
        let quiet = app.offline && !app.loaded;
        nothing(ui, r, if quiet { ic::DEVICE } else { ic::SEARCH }, if quiet { "Devices show once the sound engine answers." } else { "Nothing has that name." });
        return String::new();
    }
    let mut act: Option<Box<dyn FnOnce(&mut App)>> = None;
    list(ui, r, "devices", v.len(), ROW, |ui, i, q| match &v[i] {
        Row::Folder { key, label, count, deep } => {
            let open = app.saved.open.contains(key);
            let b = line_row(ui, q, nid("folder", key), *deep, if open { ic::DOWN } else { ic::RIGHT }, c.dim, label, &count.to_string(), *deep == 0);
            if b.clicked() {
                let key = key.clone();
                act = Some(Box::new(move |a| {
                    if key == "racks" && !open {
                        crate::racks::refresh(a);
                        if a.racks.is_empty() {
                            a.toast("Right-click a device and choose Save to your racks to keep it here", false);
                        }
                    }
                    if open { a.saved.open.remove(&key); } else { a.saved.open.insert(key); }
                    a.save();
                }));
            }
        }
        Row::Rack { at, deep } => {
            let Some(rack) = app.racks.get(*at).cloned() else { return };
            let n = rack.step.count() - 1;
            let note = if rack.step.is_rack() { n.to_string() } else { String::new() };
            let b = line_row(ui, q, nid("rack", &rack.name), *deep, ic::DEVICES, c.mauve, &rack.name, &note, false);
            kit::help(&b, || match n {
                0 => format!("{}. Drag onto a track, or double-click.", rack.name),
                1 => format!("{}, with 1 device inside. Drag onto a track, or double-click.", rack.name),
                n => format!("{}, with {n} devices inside. Drag onto a track, or double-click.", rack.name),
            });
            if b.drag_started() {
                let (step, missing) = crate::racks::ready(app, &rack.step);
                if !missing.is_empty() {
                    app.toast(&format!("Not on this PC, so silent for now: {}", missing.join(", ")), true);
                }
                app.carry = Some(Carry::Device(step));
            }
            if b.double_clicked() || (b.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                let s = rack.step.clone();
                act = Some(Box::new(move |a| put_rack(a, &s)));
            }
            on_right(app, &b, |a| {
                let mut v = step_items(a, &crate::racks::ready(a, &rack.step).0);
                let r = rack.clone();
                v.push(line());
                v.push(item("Remove from your racks", move |a| crate::racks::remove(a, &r)).icon(ic::TRASH));
                v
            });
        }
        Row::Device { step, label, tag, about, deep } => {
            let (glyph, tint) = if step.is_rack() { (ic::DEVICES, c.mauve) } else if step.is_plugin() { (ic::WINDOW, c.sky) } else { (ic::DEVICE, c.blue) };
            let b = line_row(ui, q, nid("dev", &format!("{}|{}|{label}|{i}", step.kind, step.uid)), *deep, glyph, tint, label, tag, false);
            kit::help(&b, || if about.is_empty() { format!("{label}. Drag onto a track, or double-click.") } else { format!("{label}: {about}") });
            if b.drag_started() {
                app.carry = Some(Carry::Device(step.clone()));
            }
            if b.double_clicked() || (b.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                let s = step.clone();
                act = Some(Box::new(move |a| put(a, s)));
            }
            on_right(app, &b, |a| step_items(a, step));
        }
    });
    if let Some(f) = act {
        f(app);
    }
    let n = app.plugins.plugins.len() + app.plugins.vst2.plugins.len();
    if app.offline && !app.loaded {
        "Fills in once the sound engine answers".into()
    } else if busy {
        format!("Looking for plug-ins, {n} so far")
    } else { format!("{} built in, {n} plug-ins", app.fx.kinds.len()) }
}

fn sounds(app: &mut App, ui: &mut Ui, r: Rect) -> String {
    let c = pal();
    app.need(FILES);
    let d = app.doc(FILES);
    let find = app.query.clone();
    let files: Vec<&Value> = d["files"].as_array().map(|v| v.iter().filter(|x| hit(&find, x["name"].as_str().unwrap_or(""))).collect()).unwrap_or_default();
    let open = Rect::from_min_max(pos2(r.left(), r.bottom() - 28.0), r.max);
    if kit::btn("Open the folder").icon(ic::FOLDER).show(ui, open, nid("sounds", "folder")).clicked() {
        app.post("/app/open", json!({"what": "recordings"}));
    }
    let r = r.with_max_y(open.top() - 8.0);
    if files.is_empty() {
        nothing(ui, r, ic::MUSIC, if find.is_empty() { "Recordings and sounds show up here." } else { "Nothing has that name." });
        return String::new();
    }
    let dir = d["dir"].as_str().unwrap_or("").trim_end_matches(['/', '\\']).to_string();
    list(ui, r, "sounds", files.len(), ROW, |ui, i, q| {
        let name = files[i]["name"].as_str().unwrap_or("");
        let secs = files[i]["seconds"].as_f64().unwrap_or(0.0);
        let stem = name.rsplit_once('.').map_or(name, |x| x.0);
        let b = line_row(ui, q, nid("sound", name), 0, ic::WAVE, c.green, stem, &length(secs), false);
        kit::help(&b, || format!("{name}. Drag onto a clip slot or the arrangement."));
        let full = if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") };
        if b.drag_started() {
            app.carry = Some(Carry::Sound(full.clone()));
        }
        if b.double_clicked() {
            place(app, &full);
        }
        on_right(app, &b, |_| {
            let f1 = full.clone();
            vec![item("Put in the next empty slot", move |a| place(a, &f1)).icon(ic::PLUS)]
        });
    });
    match files.len() {
        1 => "1 sound".into(),
        n => format!("{n} sounds"),
    }
}

pub fn length(secs: f64) -> String {
    if secs < 60.0 { format!("{secs:.1} s") } else { format!("{}:{:02}", secs as u64 / 60, secs as u64 % 60) }
}

/// Into the chosen slot, or the first empty one on the chosen track.
pub(crate) fn place(a: &mut App, file: &str) {
    let ses = a.ses.clone();
    let at = a.slot.clone().filter(|(t, n)| ses.strip(t).is_some_and(|s| s.clips.get(*n).is_none_or(|c| c.is_none())));
    let at = at.or_else(|| {
        let id = a.main_sel().map(str::to_string).filter(|i| ses.kind(i) == Some(Kind::Audio))?;
        let s = ses.strip(&id)?;
        Some((id, s.clips.iter().position(|c| c.is_none()).unwrap_or(s.clips.len())))
    });
    match at {
        Some((t, n)) => crate::session::add_sound(a, &t, n, file),
        None => a.toast("Choose an audio track first", true),
    }
}

fn program_items(app: &App, p: &Program) -> Vec<Item> {
    let from = |p: &Program| json!(Source::Process { process: p.exe.clone() });
    let (body, name) = (json!({"kind": "track", "name": p.name, "from": from(p)}), p.name.clone());
    let mut v = vec![item("New track from it", move |a| {
        a.post("/app/session/add", body.clone());
        a.toast(&format!("Added a track for {name}"), false);
    }).icon(ic::PLUS)];
    if let Some(id) = app.main_sel().filter(|i| app.ses.kind(i) == Some(Kind::Audio)) {
        let (id, src) = (id.to_string(), from(p));
        v.push(item(&format!("Hear it on {}", app.ses.name_of(&id)), move |a| a.set_strip(&id, json!({"from": src}))).icon(ic::RIGHT));
    }
    for (kind, dir, title, now) in [("playback", "output", "Send its sound to", &p.output_device), ("recording", "input", "Its microphone is", &p.input_device)] {
        let list: Vec<_> = app.host.devices.iter().filter(|d| d.kind == kind).collect();
        if list.is_empty() {
            continue;
        }
        let set = |label: &str, dev: Value, on: bool| {
            let exe = p.exe.clone();
            item(label, move |a| a.host_post("/program", json!({"exe": exe, "device_id": dev, "direction": dir}))).tick(on)
        };
        let mut sub = vec![set("Whatever Windows uses", Value::Null, now.is_none()), line()];
        sub.extend(list.iter().map(|d| set(&d.name, json!(d.id), now.as_deref().is_some_and(|n| app.windows_id(n) == d.endpoint_id))));
        v.push(more(title, sub).icon(if dir == "input" { ic::MIC } else { ic::SPEAKER }));
    }
    v
}

fn programs(app: &mut App, ui: &mut Ui, r: Rect) -> String {
    let c = pal();
    let all = app.programs.clone();
    let find = app.query.clone();
    let v: Vec<&Program> = all.iter().filter(|p| hit(&find, &format!("{} {}", p.name, p.exe))).collect();
    if v.is_empty() {
        nothing(ui, r, ic::APP, if find.is_empty() { "No programs are using sound." } else { "Nothing has that name." });
        return String::new();
    }
    let says = |app: &App, p: &Program| app.program_device(&p.output_device).map_or_else(|| "Windows default".to_string(), |d| format!("Plays into {d}"));
    // A long device name takes a second line, and every row makes room for it.
    let tall = v.iter().any(|p| kit::width(ui.painter(), &says(app, p), f(11.5)) > r.width() - 62.0);
    list(ui, r, "programs", v.len(), if tall { 58.0 } else { 44.0 }, |ui, i, q| {
        let p = v[i];
        let q = q.shrink2(vec2(0.0, 1.0));
        let b = ui.interact(q, nid("program", &p.exe), Sense::click());
        b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &p.name));
        if b.hovered() || b.has_focus() {
            kit::edge_for(ui, q, 8.0, &b, None);
        }
        let at = Rect::from_center_size(pos2(q.left() + 22.0, q.center().y), vec2(22.0, 22.0));
        icon(ui, at, p);
        let split = if tall { q.top() + 22.0 } else { q.center().y };
        let t = Rect::from_min_max(pos2(q.left() + 42.0, q.top() + 4.0), pos2(q.right() - 8.0, split + 2.0));
        kit::text(ui.painter(), t, Align2::LEFT_CENTER, &p.name, f(13.0), c.text);
        let line = says(app, p);
        if tall {
            let mut job = egui::text::LayoutJob::simple(line, f(11.5), c.dim, t.width());
            job.wrap.max_rows = 2;
            ui.painter().galley(pos2(t.left(), split + 2.0), ui.painter().layout_job(job), c.dim);
        } else {
            kit::text(ui.painter(), Rect::from_min_max(pos2(t.left(), split), pos2(t.right(), q.bottom() - 4.0)), Align2::LEFT_CENTER, &line, f(11.5), c.dim);
        }
        kit::help(&b, || format!("{}. Click to choose where its sound goes.", p.name));
        if b.clicked() {
            let items = program_items(app, p);
            app.menu = Some(crate::overlay::Menu::under(q, items));
        }
        on_right(app, &b, |a| program_items(a, p));
    });
    match v.len() {
        1 => "1 program".into(),
        n => format!("{n} programs"),
    }
}

// ---- program icons ----

fn unbase(s: &str) -> Vec<u8> {
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(s.len() * 3 / 4), 0u32, 0);
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

fn picture(b64: &str) -> Option<egui::ColorImage> {
    from_png(&unbase(b64))
}

pub fn from_png(png: &[u8]) -> Option<egui::ColorImage> {
    let mut d = png::Decoder::new(std::io::Cursor::new(png));
    d.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut r = d.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()?];
    let i = r.next_frame(&mut buf).ok()?;
    let size = [i.width as usize, i.height as usize];
    match i.color_type {
        png::ColorType::Rgba => Some(egui::ColorImage::from_rgba_unmultiplied(size, &buf[..size[0] * size[1] * 4])),
        png::ColorType::GrayscaleAlpha => {
            let px: Vec<u8> = buf[..size[0] * size[1] * 2].chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect();
            Some(egui::ColorImage::from_rgba_unmultiplied(size, &px))
        }
        _ => None,
    }
}

/// A program's own icon, kept once drawn. A plain one stands in when it has none.
pub fn icon(ui: &Ui, r: Rect, p: &Program) {
    let key = nid("picture", &p.exe);
    let tex = ui.data(|d| d.get_temp::<Option<TextureHandle>>(key)).unwrap_or_else(|| {
        let t = p.icon_png_base64.as_deref().and_then(picture).map(|i| ui.ctx().load_texture(&p.exe, i, egui::TextureOptions::LINEAR));
        ui.data_mut(|d| d.insert_temp(key, t.clone()));
        t
    });
    match tex {
        Some(t) => {
            ui.painter().image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            ui.painter().text(r.center(), Align2::CENTER_CENTER, ic::APP, f(16.0), pal().dim);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_takes_words_in_any_order() {
        assert!(hit("delay echo", "Echo Boy Delay"));
        assert!(!hit("delay zz", "Echo Boy Delay"));
        assert!(hit("", "anything"));
    }

    #[test]
    fn icons_decode() {
        assert_eq!(unbase("SGVsbG8="), b"Hello");
    }

    #[test]
    fn older_plugins_keep_their_file() {
        let p = PluginInfo { name: "X".into(), uid: "7".into(), path: "C:/x.dll".into(), ..Default::default() };
        assert_eq!(plugin_step(&p, true).extra["path"], "C:/x.dll");
        assert!(!plugin_step(&p, false).extra.contains_key("path"));
    }
}
