//! The device panel: the chosen strip's effects, left to right in the order sound passes.

use crate::app::{nid, App, At, Carry};
use crate::eq;
use crate::keys::{self, tip};
use crate::kit;
use crate::layout::GAP;
use crate::measure;
use crate::moves;
use crate::space;
use crate::model::{Fx, LivePlugin, Macro, MacroMap, Param, Step};
use crate::overlay::{head, item, line, more, on_right, para, scroll, Item, Menu};
use crate::session::{learnable, strip_colour};
use crate::theme::{f, fb, ic, mix, pal};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Rect, Sense, Ui};
use serde_json::{json, Value};
use std::rc::Rc;

/// A device's title row.
const TOP: f32 = 30.0;
/// One control: name, knob, value.
pub(crate) const CELL: egui::Vec2 = egui::Vec2::new(84.0, 61.0);
const FOLDED: f32 = 34.0;
const SIDE: f32 = 168.0;
const WIDEST: usize = 24;
const MACROS: usize = 8;

// ---- values ----

/// Settings that span a wide range move evenly by ear rather than by number.
pub fn by_ear(p: &Param) -> bool {
    p.min > 0.0 && p.max / p.min >= 50.0
}

pub fn to01(p: &Param, v: f32) -> f32 {
    if p.max <= p.min {
        return 0.0;
    }
    let v = v.clamp(p.min, p.max);
    if by_ear(p) { (v / p.min).ln() / (p.max / p.min).ln() } else { (v - p.min) / (p.max - p.min) }
}

pub(crate) fn from01(p: &Param, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let v = if by_ear(p) { p.min * (p.max / p.min).powf(x) } else { p.min + (p.max - p.min) * x };
    if p.step > 0.0 { (p.min + ((v - p.min) / p.step).round() * p.step).clamp(p.min, p.max) } else { v }
}

pub fn shown(p: &Param, v: f32) -> String {
    if p.kind == "pick" {
        return p.choices.get(v.round().max(0.0) as usize).cloned().unwrap_or_default();
    }
    if p.kind == "switch" {
        return if v >= 0.5 { "On" } else { "Off" }.into();
    }
    let (v, unit) = match p.unit.as_str() {
        "Hz" if v.abs() >= 1000.0 => return format!("{:.1} kHz", v / 1000.0),
        "sixteenths" => return format!("{v:.0}/16"),
        "ms" if v.abs() >= 1000.0 => return format!("{:.2} s", v / 1000.0),
        "note" => return kit::note_name(v),
        "semitones" => (v, "st"),
        u => (v, u),
    };
    let v = if v.abs() < 0.0005 { 0.0 } else { v };
    let n = if p.step >= 1.0 || v.abs() >= 1000.0 { format!("{v:.0}") } else if p.step >= 0.1 || v.abs() >= 10.0 { format!("{v:.1}") } else { format!("{v:.2}") };
    match unit {
        "" => n,
        "%" | "x" | "×" | ":1" | "°" => format!("{n}{unit}"),
        u => format!("{n} {u}"),
    }
}

/// The two ends of a setting a MIDI knob is being tied to.
pub fn range_of(app: &App, target: &Value) -> Option<[f32; 2]> {
    if target["do"] == "level" {
        // Levels run along the fader's travel, so a knob feels like the fader; pan goes side to side.
        return Some(if target["what"] == "pan" { [-1.0, 1.0] } else { [0.0, 1.0] });
    }
    let chain = app.fx.chain(target["chain"].as_str()?)?;
    fn find<'a>(l: &'a [Step], id: &str) -> Option<&'a Step> {
        l.iter().find_map(|s| if s.id == id { Some(s) } else { find(&s.effects, id) })
    }
    let s = find(&chain.effects, target["effect"].as_str()?)?;
    let want = target["param"].as_str()?;
    if want.starts_with("macro") {
        return Some([0.0, 1.0]);
    }
    app.fx.kinds.iter().find(|k| k.id == s.kind)?.params.iter().find(|p| p.id == want).map(|p| [p.min, p.max])
}

// ---- changing the chain ----

pub fn remove(a: &mut App, at: &At) {
    let Some(name) = a.fx.chain(&at.0).and_then(|c| c.at(&at.1)).map(|s| s.title(&a.fx.kinds).to_string()) else { return };
    let path = at.1.clone();
    a.edit_chain(&at.0, |c| {
        let Some((&i, up)) = path.split_last() else { return false };
        let Some(l) = c.list_mut(up) else { return false };
        if i >= l.len() {
            return false;
        }
        l.remove(i);
        true
    });
    a.step = None;
    a.toast_with(&format!("{name} removed"), "Undo", |a| a.post("/app/undo", json!({})));
}

/// Gives a copied step, and everything inside it, no name of its own. The engine hands out new ones.
pub(crate) fn fresh(mut s: Step) -> Step {
    fn clean(s: &mut Step) {
        s.id.clear();
        s.effects.iter_mut().for_each(clean);
    }
    fn tied(s: &Step) -> bool {
        !s.maps.is_empty() || s.macros.iter().any(|m| !m.maps.is_empty()) || s.effects.iter().any(tied)
    }
    if !tied(&s) {
        clean(&mut s);
    } else {
        // Macros and LFOs find their settings by step name, so new names have to be given here.
        fn names(s: &mut Step, n: &mut u64, map: &mut Vec<(String, String)>) {
            *n += 1;
            let new = format!("s{:x}", *n);
            map.push((std::mem::replace(&mut s.id, new.clone()), new));
            s.effects.iter_mut().for_each(|e| names(e, n, map));
        }
        fn point(s: &mut Step, map: &[(String, String)]) {
            for m in s.macros.iter_mut().flat_map(|m| m.maps.iter_mut()).chain(s.maps.iter_mut()) {
                if let Some((_, new)) = map.iter().find(|(old, _)| *old == m.step) {
                    m.step = new.clone();
                }
            }
            s.effects.iter_mut().for_each(|e| point(e, map));
        }
        let mut n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) & 0xffff_ffff_ffff;
        let mut map = vec![];
        names(&mut s, &mut n, &mut map);
        point(&mut s, &map);
    }
    s
}

fn duplicate(a: &mut App, at: &At) {
    let path = at.1.clone();
    a.edit_chain(&at.0, |c| {
        let Some((&i, up)) = path.split_last() else { return false };
        let Some(copy) = c.at(&path).cloned().map(fresh) else { return false };
        let Some(l) = c.list_mut(up) else { return false };
        l.insert(i + 1, copy);
        true
    });
}

/// Puts a step inside a new rack, or takes a rack apart.
fn rack(a: &mut App, at: &At, make: bool) {
    let path = at.1.clone();
    a.edit_chain(&at.0, |c| {
        let Some((&i, up)) = path.split_last() else { return false };
        let Some(l) = c.list_mut(up) else { return false };
        if i >= l.len() {
            return false;
        }
        let s = l.remove(i);
        if make {
            l.insert(i, Step { kind: "group".into(), on: true, name: "Rack".into(), effects: vec![s], ..Default::default() });
        } else {
            l.splice(i..i, s.effects);
        }
        true
    });
    a.step = None;
}

/// Ties a setting to one of its rack's macro knobs. None unties it.
fn follow(a: &mut App, chain: &str, rack: &[usize], step: &str, p: &Param, knob: Option<usize>) {
    let (step, param, min, max, name) = (step.to_string(), p.id.clone(), p.min, p.max, p.label.clone());
    let rack = rack.to_vec();
    a.edit_chain(chain, |c| {
        let Some(r) = c.at_mut(&rack) else { return false };
        for m in &mut r.macros {
            m.maps.retain(|x| !(x.step == step && x.param == param));
        }
        if let Some(k) = knob {
            while r.macros.len() <= k {
                r.macros.push(Macro::default());
            }
            if r.macros[k].name.is_empty() {
                r.macros[k].name = name;
            }
            r.macros[k].maps.push(MacroMap { step, param, min, max });
        }
        true
    });
}

fn listens(kind: &str) -> bool {
    matches!(kind, "compressor" | "tube-compressor" | "gate" | "glue-compressor" | "vocoder" | "multiband-dynamics")
}

fn hear_menu(app: &App, at: &At, now: &str) -> Vec<Item> {
    let mut v = vec![{
        let at = at.clone();
        item("Its own sound", move |a| hear(a, &at, "")).tick(now.is_empty())
    }];
    v.push(line());
    for (_, s) in app.ses.shown_tracks() {
        let (at, id) = (at.clone(), s.id.clone());
        v.push(item(&s.name, move |a| hear(a, &at, &id)).dot(strip_colour(s)).tick(now == s.id));
    }
    for s in &app.ses.returns {
        let (at, id) = (at.clone(), s.id.clone());
        v.push(item(&s.name, move |a| hear(a, &at, &id)).dot(strip_colour(s)).tick(now == s.id));
    }
    v
}

fn hear(a: &mut App, at: &At, from: &str) {
    let path = at.1.clone();
    a.edit_chain(&at.0, |c| {
        let Some(s) = c.at_mut(&path) else { return false };
        if from.is_empty() { s.extra.remove("sc_src") } else { s.extra.insert("sc_src".into(), json!(from)) };
        true
    });
}

pub fn step_menu(app: &App, at: &At) -> Vec<Item> {
    let Some(s) = app.fx.chain(&at.0).and_then(|c| c.at(&at.1)) else { return vec![] };
    let own = || at.clone();
    let title = s.title(&app.fx.kinds).to_string();
    let mut v = vec![];
    let (a1, on) = (own(), !s.on);
    v.push(item(if on { "Turn on" } else { "Turn off" }, move |a| a.step_on(&a1, on)).icon(ic::POWER));
    if s.is_plugin() {
        let a1 = own();
        v.push(item("Open its window", move |a| a.open_window(&a1)).icon(ic::WINDOW));
    }
    let a1 = own();
    v.push(item("Rename", move |a| a.start_rename(what(&a1), &title)).icon(ic::EDIT).hint(keys::shown(app, "rename")));
    v.push(line());
    let a1 = own();
    v.push(item("Duplicate", move |a| duplicate(a, &a1)).icon(ic::PLUS));
    let i = *at.1.last().unwrap_or(&0);
    for (label, glyph, to, ok) in [("Move left", ic::LEFT, i.saturating_sub(1), i > 0), ("Move right", ic::RIGHT, i + 2, i + 1 < siblings(app, at))] {
        let a1 = own();
        v.push(item(label, move |a| a.move_step(a1.clone(), a1.0.clone(), a1.1[..a1.1.len() - 1].to_vec(), to)).icon(glyph).when(ok));
    }
    let a1 = own();
    v.push(item("Put in a rack", move |a| rack(a, &a1, true)).icon(ic::FOLDER));
    if s.is_rack() {
        let a1 = own();
        v.push(item("Take the rack apart", move |a| rack(a, &a1, false)).icon(ic::OPEN));
    }
    let a1 = own();
    v.push(item("Save to your racks", move |a| crate::racks::save(a, &a1)).icon(ic::SAVE).when(app.path.is_some()));
    if listens(&s.kind) {
        v.push(more("Listen to", hear_menu(app, at, s.extra.get("sc_src").and_then(Value::as_str).unwrap_or(""))).icon(ic::HEADPHONES));
    }
    if s.kind == space::KIND {
        v.push(more("Recording", space::menu(app, at, space::of(s))).icon(ic::WAVE));
    }
    if !s.is_plugin() && !s.is_rack() {
        let a1 = own();
        v.push(item("Put every setting back", move |a| {
            let path = a1.1.clone();
            a.edit_chain(&a1.0, |c| c.at_mut(&path).map(|s| s.params.clear()).is_some());
        }).icon(ic::REFRESH));
    }
    v.push(line());
    let a1 = own();
    v.push(item("Remove", move |a| remove(a, &a1)).icon(ic::TRASH).hint(keys::shown(app, "delete")));
    v
}

fn siblings(app: &App, at: &At) -> usize {
    let Some(c) = app.fx.chain(&at.0) else { return 0 };
    let up = &at.1[..at.1.len().saturating_sub(1)];
    if up.is_empty() { c.effects.len() } else { c.at(up).map_or(0, |s| s.effects.len()) }
}

fn what(at: &At) -> String {
    format!("step:{}:{}", at.0, crate::app::path_text(&at.1))
}

/// Every built-in effect by group, then plug-ins by maker.
pub fn add_menu(app: &App, strip: &str, place: Option<(Vec<usize>, usize)>) -> Vec<Item> {
    let add = |step: Step| {
        let (strip, place) = (strip.to_string(), place.clone());
        move |a: &mut App| a.add_step(&strip, step.clone(), place.clone())
    };
    let mut v = vec![head("Built in")];
    let mut groups: Vec<&str> = vec![];
    for k in &app.fx.kinds {
        if !groups.contains(&k.group.as_str()) {
            groups.push(&k.group);
        }
    }
    for g in groups {
        let list = app.fx.kinds.iter().filter(|k| k.group == g).map(|k| item(&k.name, add(Step { kind: k.id.clone(), on: true, ..Default::default() })).icon(ic::DEVICE)).collect();
        v.push(more(g, list).icon(ic::FOLDER));
    }
    v.push(item("Empty rack", add(Step { kind: "group".into(), on: true, name: "Rack".into(), ..Default::default() })).icon(ic::DEVICES));
    v.push(line());
    v.push(item("Plug-ins", |a| {
        a.saved.browser = true;
        a.saved.browser_tab = "devices".into();
        a.saved.open.insert("plug".into());
    }).icon(ic::BROWSER));
    v
}

// ---- working out the widths ----

struct Card {
    path: Vec<usize>,
    x: f32,
    w: f32,
    folded: bool,
}
/// A place a carried device can land: before `index` of the list at `list`.
struct Gap {
    list: Vec<usize>,
    index: usize,
    x: f32,
}
#[derive(Default)]
struct Plan {
    cards: Vec<Card>,
    gaps: Vec<Gap>,
    /// Open racks, from their card to the end of what is inside.
    spans: Vec<(f32, f32, usize)>,
    end: f32,
}

fn wide(ui: &Ui, p: &Param, name: &str) -> bool {
    let q = ui.painter();
    let label = kit::width(q, name, f(11.0));
    let value = p.choices.iter().map(|c| kit::width(q, c, f(12.0)) + 34.0).fold(0.0, f32::max);
    label.max(value) > CELL.x - 8.0
}

/// Places each control on a grid `cols` wide. Returns (column, row, cells) for each, and the rows used.
fn grid(wides: &[bool], cols: usize) -> (Vec<(usize, usize, usize)>, usize) {
    let (mut x, mut y) = (0, 0);
    let v = wides.iter().map(|&w| {
        let n = if w { 2.min(cols) } else { 1 };
        if x + n > cols {
            x = 0;
            y += 1;
        }
        let at = (x, y, n);
        x += n;
        at
    }).collect();
    (v, if wides.is_empty() { 0 } else { y + 1 })
}

/// Settings laid out in columns: where each goes (column, row, cells), what it is called there, and
/// the names of the rows.
#[derive(Debug)]
struct Laid {
    cells: Vec<(usize, usize, usize)>,
    names: Vec<String>,
    heads: Vec<(usize, usize, String)>,
    cols: usize,
}

/// Which set a setting belongs to and which one of the set it is: `left_pan` is the pan of `left`,
/// `drive2` is the drive of `2`.
fn part(id: &str) -> Option<(&str, &str)> {
    let name = id.trim_end_matches(|c: char| c.is_ascii_digit());
    id.split_once('_').or_else(|| (!name.is_empty() && name.len() < id.len()).then(|| (&id[name.len()..], name)))
}

/// Effects with the same settings several times over (three echoes, five notes) get a row for each,
/// so the same setting is always under itself. None when an effect has no such sets.
fn line_up(params: &[&Param], rows: usize, wide: &dyn Fn(&Param, &str) -> bool) -> Option<Laid> {
    let mut runs: Vec<(Option<&str>, Vec<usize>)> = vec![];
    for (i, p) in params.iter().enumerate() {
        let key = part(&p.id).map(|x| x.0);
        match runs.last_mut() {
            Some((k, v)) if *k == key => v.push(i),
            _ => runs.push((key, vec![i])),
        }
    }
    let fields = |v: &[usize]| v.iter().map(|&i| part(&params[i].id).map_or("", |x| x.1)).collect::<Vec<_>>();
    let mut out = Laid { cells: vec![(0, 0, 1); params.len()], names: params.iter().map(|p| p.label.clone()).collect(), heads: vec![], cols: 0 };
    let mut loose: Vec<usize> = vec![];
    let (mut at, mut any) = (0, false);
    while at < runs.len() {
        let same = |r: &(Option<&str>, Vec<usize>)| r.0.is_some() && r.1.len() >= 3 && fields(&r.1) == fields(&runs[at].1);
        let n = runs[at..].iter().take_while(|r| same(r)).count();
        if n < 2 || rows < 2 {
            loose.extend(&runs[at].1);
            at += 1;
            continue;
        }
        any = true;
        spread(params, &mut loose, rows, wide, &mut out);
        for block in runs[at..at + n].chunks(rows) {
            let mut x = out.cols;
            for (y, (_, v)) in block.iter().enumerate() {
                let words: Vec<Vec<&str>> = v.iter().map(|&i| params[i].label.split(' ').collect()).collect();
                let shared = (0..).take_while(|&k| words.iter().all(|w| w.len() > k + 1 && w[k] == words[0][k])).count();
                if shared > 0 {
                    out.heads.push((x, y, words[0][..shared].join(" ")));
                }
                for (&i, w) in v.iter().zip(&words) {
                    out.names[i] = capital(&w[shared..].join(" "));
                }
            }
            x += block.iter().enumerate().any(|(y, _)| out.heads.iter().any(|h| h.0 == x && h.1 == y)) as usize;
            for k in 0..block[0].1.len() {
                let n = if block.iter().any(|(_, v)| wide(params[v[k]], &out.names[v[k]])) { 2 } else { 1 };
                for (y, (_, v)) in block.iter().enumerate() {
                    out.cells[v[k]] = (x, y, n);
                }
                x += n;
            }
            out.cols = x;
        }
        at += n;
    }
    spread(params, &mut loose, rows, wide, &mut out);
    any.then_some(out)
}

/// Puts the settings that belong to no set in the fewest columns that hold them, after what is there.
fn spread(params: &[&Param], loose: &mut Vec<usize>, rows: usize, wide: &dyn Fn(&Param, &str) -> bool, out: &mut Laid) {
    if loose.is_empty() {
        return;
    }
    let wides: Vec<bool> = loose.iter().map(|&i| wide(params[i], &params[i].label)).collect();
    let mut cols = if wides.contains(&true) { 2 } else { 1 };
    while grid(&wides, cols).1 > rows {
        cols += 1;
    }
    for (i, (x, y, n)) in loose.drain(..).zip(grid(&wides, cols).0) {
        out.cells[i] = (out.cols + x, y, n);
    }
    out.cols += cols;
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |a| a.to_uppercase().chain(c).collect())
}

fn natural(ui: &Ui, fx: &Fx, s: &Step, h: f32) -> f32 {
    if s.is_plugin() {
        return 216.0;
    }
    if s.is_rack() {
        return CELL.x * 4.0 + 16.0;
    }
    if eq::is(&s.kind) {
        return eq::width(h - TOP - 10.0);
    }
    let Some(k) = fx.kinds.iter().find(|k| k.id == s.kind) else { return 216.0 };
    let key = nid("natural", &format!("{}|{}|{}", s.kind, h as i32, k.params.len()));
    if let Some(w) = ui.data(|d| d.get_temp::<f32>(key)) {
        return w;
    }
    let params: Vec<&Param> = k.params.iter().filter(|p| !moves::drawn(&k.id, &p.id)).collect();
    let wides: Vec<bool> = params.iter().map(|p| wide(ui, p, &p.label)).collect();
    let room = h - TOP - 10.0 - if listens(&s.kind) || s.kind == space::KIND { 30.0 } else { 0.0 };
    let rows = (((room + 1.0) / CELL.y) as usize).max(1);
    let least = if wides.contains(&true) { 2 } else { 1 };
    let cols = match line_up(&params, rows, &|p, name| wide(ui, p, name)) {
        Some(l) => l.cols,
        None => (least..WIDEST).find(|&c| grid(&wides, c).1 <= rows).unwrap_or(WIDEST),
    };
    let title = kit::width(ui.painter(), &k.name, fb(13.0)) + 108.0;
    let w = if measure::has(&s.kind) || moves::has(&s.kind) { measure::WIDTH + cols.clamp(2, 4) as f32 * CELL.x + 24.0 } else { (cols as f32 * CELL.x + 16.0).max(title) };
    ui.data_mut(|d| d.insert_temp(key, w));
    w
}

/// The width a knob's place on a rack needs for the longest of the knob names.
fn macro_room(p: &egui::Painter, s: &Step) -> f32 {
    s.macros.iter().take(MACROS).map(|m| kit::width(p, &m.name, f(11.0)) + 5.0).fold(64.0, f32::max).ceil()
}

/// The narrowest a card can be and still show its name, and every name inside it, in full.
fn least(p: &egui::Painter, fx: &Fx, s: &Step) -> f32 {
    // The power button on the left, the buttons on the right and the gaps between them.
    let tools = 1 + usize::from(s.is_plugin()) + usize::from(s.is_rack());
    let mut w = kit::width(p, s.title(&fx.kinds), fb(13.0)) + 43.0 + 26.0 * tools as f32;
    if s.is_rack() {
        for e in &s.effects {
            // A row inside: the card's padding, the list's scroll bar, the switch and the row's padding.
            w = w.max(kit::width(p, e.title(&fx.kinds), f(12.5)) + 71.0);
        }
        if s.macros.iter().any(|m| !m.maps.is_empty() || !m.name.is_empty()) {
            w = w.max(4.0 * macro_room(p, s) + 16.0);
        }
    }
    w.ceil().max(150.0)
}

fn plan(app: &App, ui: &Ui, chain: &str, list: &[Step], path: &mut Vec<usize>, h: f32, out: &mut Plan) {
    for (i, s) in list.iter().enumerate() {
        out.gaps.push(Gap { list: path.clone(), index: i, x: out.end });
        path.push(i);
        let key = App::fold_key(&(chain.into(), path.clone()));
        let folded = app.saved.folds.contains(&key);
        let w = if folded { FOLDED } else { app.saved.card_w.get(&key).copied().unwrap_or_else(|| natural(ui, &app.fx, s, h)).max(least(ui.painter(), &app.fx, s)) };
        let x0 = out.end;
        out.cards.push(Card { path: path.clone(), x: x0, w, folded });
        out.end += w + GAP;
        if s.is_rack() && !folded && app.saved.open.contains(&inside(&key)) {
            plan(app, ui, chain, &s.effects, path, h, out);
            out.spans.push((x0, out.end - GAP, path.len()));
            out.end += GAP;
        }
        path.pop();
    }
    out.gaps.push(Gap { list: path.clone(), index: list.len(), x: out.end });
    if !path.is_empty() {
        // Room to drop at the end of a rack without it reading as "after the rack".
        out.end += 16.0;
    }
}

fn inside(key: &str) -> String {
    format!("in:{key}")
}

// ---- drawing ----

pub fn show(app: &mut App, ui: &mut Ui, r: Rect) {
    let c = pal();
    kit::card(ui.painter(), r);
    let ses = app.ses.clone();
    let Some(id) = app.main_sel().map(str::to_string).filter(|i| ses.strip(i).is_some()) else {
        nothing(ui, r, ic::DEVICE, if app.offline && !app.loaded { "Devices show once the sound engine answers." } else { "Choose a track to see its devices." });
        return;
    };
    let strip = ses.strip(&id).unwrap();
    let chain = app.chain_of(&id);
    // As wide as the track's name needs.
    let side_w = SIDE.max((kit::width(ui.painter(), ses.name_of(&id), fb(14.0)) + 23.0).ceil());
    let side = Rect::from_min_max(r.min + vec2(10.0, 8.0), pos2(r.left() + side_w, r.bottom() - 8.0));
    // Who this is, and what works on the whole chain.
    let line1 = Rect::from_min_size(side.min, vec2(side.width(), 26.0));
    ui.painter().rect_filled(Rect::from_min_size(line1.min + vec2(0.0, 4.0), vec2(4.0, 18.0)), kit::cr(2.0), strip_colour(strip));
    kit::text(ui.painter(), line1.with_min_x(line1.left() + 12.0), Align2::LEFT_CENTER, ses.name_of(&id), fb(14.0), c.text);
    let fx = app.fx.clone();
    let list = chain.as_deref().and_then(|n| fx.chain(n));
    let count = list.map_or(0, |l| l.effects.iter().map(Step::count).sum::<usize>());
    let say = match count {
        0 => "No devices".to_string(),
        1 => "1 device".into(),
        n => format!("{n} devices"),
    };
    kit::text(ui.painter(), Rect::from_min_size(side.min + vec2(12.0, 26.0), vec2(side.width() - 12.0, 18.0)), Align2::LEFT_CENTER, &say, f(12.0), c.dim);
    let add = Rect::from_min_size(side.min + vec2(0.0, 52.0), vec2(side.width(), 28.0));
    if kit::btn("Add device").icon(ic::PLUS).show(ui, add, nid("devices", "add")).clicked() {
        let items = add_menu(app, &id, None);
        app.menu = Some(Menu::under(add, items));
    }
    let half = (side.width() - GAP) / 2.0;
    let small = |n: usize| Rect::from_min_size(side.min + vec2((half + GAP) * n as f32, 88.0), vec2(half, 28.0));
    let b = kit::btn("Bypass").lit(app.fx.bypass, c.peach).show(ui, small(0), nid("devices", "bypass"));
    kit::help(&b, || "Hear every track without its effects".into());
    if b.clicked() {
        let on = !app.fx.bypass;
        app.post("/app/fx/bypass", json!({ "on": on }));
    }
    let folded = chain.as_ref().is_some_and(|n| list.is_some_and(|l| !l.effects.is_empty() && (0..l.effects.len()).all(|i| app.saved.folds.contains(&App::fold_key(&(n.clone(), vec![i]))))));
    let b = kit::btn(if folded { "Unfold" } else { "Fold" }).enabled(count > 0).show(ui, small(1), nid("devices", "fold"));
    kit::help(&b, || "Shrink every device to its name, or open them all".into());
    if let (true, Some(n), Some(l)) = (b.clicked(), &chain, list) {
        for i in 0..l.effects.len() {
            let k = App::fold_key(&(n.clone(), vec![i]));
            if folded { app.saved.folds.remove(&k); } else { app.saved.folds.insert(k); }
        }
        app.save();
    }
    if side.height() >= 152.0 {
        let q = Rect::from_min_size(side.min + vec2(0.0, 124.0), vec2(side.width(), 28.0));
        if kit::drop(ui, q, nid("devices", "preset"), fx.presets.iter().find(|p| p.key == fx.active).map_or("", |p| &p.name), "Presets", "Whole-mixer effect presets").clicked() {
            app.menu = Some(Menu::under(q, preset_menu(app)));
        }
    }
    ui.painter().rect_filled(Rect::from_min_max(pos2(r.left() + SIDE + 10.0, r.top() + 10.0), pos2(r.left() + SIDE + 12.0, r.bottom() - 10.0)), kit::cr(1.0), c.s0);

    let view = Rect::from_min_max(pos2(r.left() + SIDE + 20.0, r.top() + 8.0), pos2(r.right() - 10.0, r.bottom() - 8.0));
    let (Some(chain), Some(l)) = (chain, list) else {
        empty(app, ui, view, &id);
        return;
    };
    if l.effects.is_empty() {
        empty(app, ui, view, &id);
        return;
    }
    row(app, ui, view, &id, &chain, &l.effects);
}

fn preset_menu(app: &App) -> Vec<Item> {
    let mut v = vec![head("Bring back")];
    for p in &app.fx.presets {
        let key = p.key.clone();
        v.push(item(&p.name, move |a| a.post("/app/fx/preset/apply", json!({"key": key}))).hint(p.key.clone()).tick(p.key == app.fx.active));
    }
    if app.fx.presets.is_empty() {
        v.push(item("Nothing saved yet", |_| {}).when(false));
    }
    v.push(line());
    let save = ["A", "B", "C", "D", "E"].iter().map(|&k| {
        let name = app.fx.presets.iter().find(|p| p.key == k).map(|p| p.name.clone());
        let label = name.as_ref().map_or_else(|| format!("{k}, empty"), |n| format!("{k}, replaces {n}"));
        item(&label, move |a| {
            let name = name.clone().unwrap_or_else(|| format!("Preset {k}"));
            a.post("/app/fx/preset/save", json!({"key": k, "name": name}));
            a.toast(&format!("Saved as {name}"), false);
        })
    }).collect();
    v.push(more("Save as", save).icon(ic::SAVE));
    v
}

pub fn nothing(ui: &Ui, r: Rect, glyph: &str, s: &str) {
    let c = pal();
    let p = ui.painter();
    p.text(r.center() - vec2(0.0, 16.0), Align2::CENTER_CENTER, glyph, f(22.0), c.dim);
    // Wraps where there is no room for one line, so the hint is never cut short.
    let mut job = egui::text::LayoutJob::simple(s.into(), f(13.0), c.dim, (r.width() - 24.0).max(40.0));
    job.halign = egui::Align::Center;
    let g = p.layout_job(job);
    p.galley(pos2(r.center().x, r.center().y + 5.0), g, c.dim);
}

fn empty(app: &mut App, ui: &mut Ui, r: Rect, id: &str) {
    nothing(ui, r, ic::DEVICE, "Drag an effect here from the browser, or press Add device.");
    if matches!(app.carry, Some(Carry::Device(_) | Carry::Step(_))) && crate::session::target_edge(ui, r, kit::r_row()) {
        land(app, id, "", vec![], 0);
    }
}

/// Remembers where the carried device goes if the pointer lets go now.
fn land(app: &mut App, strip: &str, chain: &str, list: Vec<usize>, index: usize) {
    let (strip, chain) = (strip.to_string(), chain.to_string());
    match app.carry.clone() {
        Some(Carry::Device(step)) => app.drop = Some(Rc::new(move |a| a.add_step(&strip, step.clone(), Some((list.clone(), index))))),
        Some(Carry::Step(from)) if !chain.is_empty() => app.drop = Some(Rc::new(move |a| a.move_step(from.clone(), chain.clone(), list.clone(), index))),
        Some(Carry::Step(from)) => app.drop = Some(Rc::new(move |a| {
            let Some(s) = a.fx.chain(&from.0).and_then(|c| c.at(&from.1)).cloned() else { return };
            let path = from.1.clone();
            a.edit_chain(&from.0, |c| {
                let Some((&i, up)) = path.split_last() else { return false };
                c.list_mut(up).filter(|l| i < l.len()).map(|l| l.remove(i)).is_some()
            });
            a.add_step(&strip, s, None);
        })),
        _ => {}
    }
}

fn row(app: &mut App, ui: &mut Ui, r: Rect, strip: &str, chain: &str, list: &[Step]) {
    let c = pal();
    let h = r.height() - 12.0;
    let mut pl = Plan::default();
    plan(app, ui, chain, list, &mut vec![], h, &mut pl);
    let live = app.plugins.clone();
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(("devices", chain)));
    child.set_clip_rect(r.intersect(ui.clip_rect()));
    let mut area = egui::ScrollArea::horizontal().id_salt(("devices", chain)).auto_shrink(false);
    // Coming to a device chosen somewhere else, such as one just added.
    let seen = nid("devices", "seen");
    let want = app.step.clone().filter(|s| s.0 == chain);
    if ui.data(|d| d.get_temp::<Option<At>>(seen)).flatten() != want {
        if let Some(k) = want.as_ref().and_then(|w| pl.cards.iter().find(|k| k.path == w.1)) {
            let now = ui.data(|d| d.get_temp::<f32>(nid("devices", "off"))).unwrap_or(0.0);
            if k.x < now || k.x + k.w > now + r.width() {
                area = area.horizontal_scroll_offset((k.x - 24.0).clamp(0.0, (pl.end - r.width()).max(0.0)));
            }
        }
        ui.data_mut(|d| d.insert_temp(seen, want.clone()));
    }
    let out = area.show(&mut child, |ui| {
        let o = ui.max_rect().min;
        ui.allocate_rect(Rect::from_min_size(o, vec2(pl.end + 24.0, h)), Sense::hover());
        let clip = ui.clip_rect();
        for &(a, b, depth) in &pl.spans {
            let col = [c.mauve, c.sky, c.peach, c.green][(depth - 1) % 4];
            let s = Rect::from_min_max(pos2(o.x + a, o.y + h + 2.0), pos2(o.x + b, o.y + h + 5.0));
            ui.painter().rect_filled(s, kit::cr(1.5), col);
        }
        for k in &pl.cards {
            let q = Rect::from_min_size(pos2(o.x + k.x, o.y), vec2(k.w, h));
            if !q.intersects(clip) {
                continue;
            }
            let at: At = (chain.into(), k.path.clone());
            let Some(s) = app.fx.clone().chain(chain).and_then(|c| c.at(&k.path)).cloned() else { continue };
            let lp = if s.is_plugin() { live.live_at(chain, &k.path) } else { None };
            card(app, ui, q, &at, &s, k.folded, lp);
        }
        if matches!(app.carry, Some(Carry::Device(_) | Carry::Step(_))) && ui.rect_contains_pointer(clip) {
            if let Some(p) = ui.ctx().pointer_latest_pos() {
                if let Some(g) = pl.gaps.iter().min_by(|a, b| (o.x + a.x - p.x).abs().total_cmp(&(o.x + b.x - p.x).abs())) {
                    let x = o.x + g.x - GAP / 2.0;
                    ui.painter().rect_filled(Rect::from_center_size(pos2(x, o.y + h / 2.0), vec2(3.0, h)), kit::cr(1.5), c.lavender);
                    land(app, strip, chain, g.list.clone(), g.index);
                }
            }
        }
    });
    let off = out.state.clamped_offset().x;
    kit::fade(child.painter(), r, off > 1.0, off + r.width() < pl.end - GAP, c.base);
    ui.data_mut(|d| d.insert_temp(nid("devices", "off"), off));
}

fn card(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step, folded: bool, live: Option<&LivePlugin>) {
    let c = pal();
    let key = App::fold_key(at);
    let id = |part: &str| nid("device", &format!("{key}|{part}"));
    let chosen = app.step.as_ref() == Some(at);
    let bad = live.is_some_and(|l| l.failed || !l.error.is_empty());
    let kinds = app.fx.clone();
    let title = s.title(&kinds.kinds).to_string();
    let ink = if s.on { c.text } else { c.dim };

    let body = ui.interact(r, id("body"), Sense::click());
    kit::fill(ui.painter(), r, kit::r_row(), c.mantle);
    let rest = if chosen { c.lavender } else if bad { c.red } else { c.s1 };
    kit::edge_for(ui, r, kit::r_row(), &body, Some(rest));
    if body.clicked() {
        app.step = Some(at.clone());
    }
    on_right(app, &body, |a| step_menu(a, at));
    if s.kind == space::KIND {
        space::target(app, ui, r, at);
    }

    let bar = if folded { r } else { Rect::from_min_size(r.min, vec2(r.width(), TOP)) };
    let grab = ui.interact(bar.shrink(3.0), id("title"), Sense::click_and_drag());
    if grab.clicked() {
        app.step = Some(at.clone());
    }
    if grab.double_clicked() || (folded && grab.clicked()) {
        if folded { app.saved.folds.remove(&key); } else { app.saved.folds.insert(key.clone()); }
        app.save();
    }
    if grab.drag_started() {
        app.carry = Some(Carry::Step(at.clone()));
    }
    on_right(app, &grab, |a| step_menu(a, at));

    let pw = Rect::from_min_size(r.min + vec2(5.0, 4.0), vec2(24.0, 22.0));
    let b = kit::icon(ic::POWER, "On or off").quiet().size(13.0).lit(s.on, c.green).show(ui, pw, id("on"));
    kit::help(&b, || format!("{title} is {}", if s.on { "on" } else { "off" }));
    if b.clicked() {
        app.step_on(at, !s.on);
    }
    learnable(app, ui, pw, json!({"do": "effect", "chain": at.0, "effect": s.id}), &format!("{title} on and off"));
    if folded {
        kit::help(&grab, || format!("{title}. Click to open."));
        // The name reads upwards, as on a book's spine.
        let room = r.height() - 44.0;
        // A long name takes a second line; the spine has room for two.
        let mut job = egui::text::LayoutJob::simple(title.clone(), fb(12.0), ink, room);
        job.wrap.max_rows = 2;
        let g = ui.painter().layout_job(job);
        let at = pos2(r.center().x - g.size().y / 2.0, r.bottom() - 10.0);
        ui.painter().add(egui::epaint::TextShape::new(at, g, ink).with_angle(-std::f32::consts::FRAC_PI_2));
        return;
    }
    kit::help(&grab, || match (s.is_plugin(), kinds.kinds.iter().find(|k| k.id == s.kind)) {
        (true, _) => format!("{title}. Drag to move, double-click to fold."),
        (_, Some(k)) if !k.about.is_empty() => format!("{title}: {}", k.about),
        _ => format!("{title}. Drag to move, double-click to fold."),
    });

    let mut right = r.right() - 5.0;
    let mut tool = |ui: &mut Ui, glyph: &str, name: &str, part: &str, lit: Option<Color32>| {
        let q = Rect::from_min_size(pos2(right - 24.0, r.top() + 4.0), vec2(24.0, 22.0));
        right -= 26.0;
        let b = kit::icon(glyph, name).quiet().size(13.0).lit(lit.is_some(), lit.unwrap_or(c.text)).show(ui, q, id(part));
        kit::help(&b, || name.into());
        (b.clicked(), q)
    };
    let (more, q) = tool(ui, ic::MORE, "More for this device", "more", None);
    if more {
        app.menu = Some(Menu::under(q, step_menu(app, at)));
    }
    if s.is_plugin() && tool(ui, ic::WINDOW, "Open its own window", "window", None).0 {
        app.open_window(at);
    }
    if s.is_rack() {
        let open = app.saved.open.contains(&inside(&key));
        if tool(ui, if open { ic::LEFT } else { ic::RIGHT }, if open { "Hide what is inside" } else { "Show what is inside" }, "inside", open.then_some(c.mauve)).0 {
            let k = inside(&key);
            if open { app.saved.open.remove(&k); } else { app.saved.open.insert(k); }
            app.save();
        }
    }
    let name = Rect::from_min_max(pos2(pw.right() + 6.0, r.top()), pos2(right - 2.0, r.top() + TOP));
    match app.rename_box(ui, name.shrink2(vec2(0.0, 3.0)), &what(at)) {
        Some(Some(new)) => {
            let path = at.1.clone();
            app.edit_chain(&at.0, |c| c.at_mut(&path).map(|s| s.label = new.trim().to_string()).is_some());
        }
        Some(None) => {}
        None => {
            kit::text(ui.painter(), name, Align2::LEFT_CENTER, &title, fb(13.0), ink);
        }
    }
    ui.painter().rect_filled(Rect::from_min_max(pos2(r.left() + 2.0, r.top() + TOP), pos2(r.right() - 2.0, r.top() + TOP + 1.0)), 0.0, c.s0);

    let inner = Rect::from_min_max(pos2(r.left() + 8.0, r.top() + TOP + 5.0), pos2(r.right() - 8.0, r.bottom() - 5.0));
    if s.is_plugin() {
        plugin(app, ui, inner, at, s, live);
    } else if s.is_rack() {
        // Eight knobs that move nothing say less than what is in the rack.
        if s.macros.iter().any(|m| !m.maps.is_empty() || !m.name.is_empty()) {
            macros(app, ui, inner, at, s);
        } else {
            contents(app, ui, inner, at, s);
        }
    } else {
        settings(app, ui, inner, at, s);
    }

    // The right side sets how wide this device is. Double-click puts it back.
    let e = kit::splitter(ui, Rect::from_min_max(pos2(r.right() - 1.0, r.top() + TOP), pos2(r.right() + GAP - 1.0, r.bottom())), id("wide"), false, "Device width");
    if e.dragged() {
        app.saved.card_w.insert(key.clone(), (r.width() + e.drag_delta().x).clamp(150.0, 1200.0));
    }
    if e.double_clicked() {
        app.saved.card_w.remove(&key);
    }
    if e.drag_stopped() || e.double_clicked() {
        app.save();
    }
}

/// The rack a step sits in, and which of its knobs drives a setting.
fn driver<'a>(fx: &'a Fx, at: &At, step: &str, param: &str) -> Option<(Vec<usize>, usize, &'a str)> {
    let c = fx.chain(&at.0)?;
    (1..at.1.len()).rev().find_map(|n| {
        let r = c.at(&at.1[..n])?;
        let i = r.macros.iter().position(|m| m.maps.iter().any(|x| x.step == step && x.param == param))?;
        Some((at.1[..n].to_vec(), i, r.macros[i].name.as_str()))
    })
}

pub fn param_menu(app: &App, at: &At, s: &Step, p: &Param) -> Vec<Item> {
    let mut v = vec![];
    let (a1, id, def) = (at.clone(), p.id.clone(), p.def);
    v.push(item("Put it back", move |a| a.set_param(&a1, &id, def)).icon(ic::REFRESH).hint(shown(p, p.def)));
    if at.1.len() > 1 {
        let up = at.1[..at.1.len() - 1].to_vec();
        let rack = app.fx.chain(&at.0).and_then(|c| c.at(&up));
        let now = driver(&app.fx, at, &s.id, &p.id).filter(|d| d.0 == up).map(|d| d.1);
        let mut sub: Vec<Item> = (0..MACROS).map(|i| {
            let name = rack.and_then(|r| r.macros.get(i)).map(|m| m.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Knob {}", i + 1));
            let (chain, up, step, p) = (at.0.clone(), up.clone(), s.id.clone(), p.clone());
            item(&name, move |a| follow(a, &chain, &up, &step, &p, Some(i))).tick(now == Some(i))
        }).collect();
        if now.is_some() {
            let (chain, up, step, p) = (at.0.clone(), up.clone(), s.id.clone(), p.clone());
            sub.push(line());
            sub.push(item("Stop following", move |a| follow(a, &chain, &up, &step, &p, None)));
        }
        v.push(more("Follow a rack knob", sub).icon(ic::LOOP).when(!s.id.is_empty()));
    }
    v.push(moves::menu(app, at, s, p));
    let (target, label) = (learn_target(at, s, p), format!("{} {}", s.title(&app.fx.kinds), p.label));
    v.push(item("Control with a MIDI knob", move |a| a.start_learn(target.clone(), label.clone())).icon(ic::PIANO));
    v
}

fn learn_target(at: &At, s: &Step, p: &Param) -> Value {
    json!({"do": "param", "chain": at.0, "effect": s.id, "param": p.id, "value": if p.kind == "number" { json!(p.def) } else { json!("toggle") }})
}

fn settings(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step) {
    let fx = app.fx.clone();
    let Some(k) = fx.kinds.iter().find(|k| k.id == s.kind) else {
        para(ui.painter(), r.min, r.width(), "This version of Etcher doesn't know this effect. Its settings are kept.", f(12.5), pal().yellow);
        return;
    };
    if eq::is(&s.kind) {
        eq::show(app, ui, r, at, s);
        return;
    }
    let mut r = r;
    if listens(&s.kind) && r.height() > CELL.y + 30.0 {
        let q = Rect::from_min_size(r.min, vec2(r.width(), 24.0));
        let now = s.extra.get("sc_src").and_then(Value::as_str).unwrap_or("");
        let ses = app.ses.clone();
        if kit::drop(ui, q, nid("hear", &App::fold_key(at)), if now.is_empty() { "" } else { ses.name_of(now) }, "Listens to its own sound", "Which sound sets it off").clicked() {
            app.menu = Some(Menu::under(q, hear_menu(app, at, now)));
        }
        r.min.y += 30.0;
    }
    if s.kind == space::KIND && r.height() > CELL.y + 30.0 {
        space::row(app, ui, Rect::from_min_size(r.min, vec2(r.width(), 24.0)), at, s);
        r.min.y += 30.0;
    }
    if measure::has(&s.kind) {
        let (a, b) = measure::split(r, CELL.x);
        measure::show(app, ui, a, at, s);
        r = b;
    }
    if moves::has(&s.kind) {
        let (a, b) = measure::split(r, CELL.x);
        moves::show(app, ui, a, at, s);
        r = b;
    }
    if k.params.is_empty() {
        para(ui.painter(), r.min, r.width(), if k.about.is_empty() { "Nothing to set." } else { &k.about }, f(12.5), pal().dim);
        return;
    }
    let params: Vec<&Param> = k.params.iter().filter(|p| !moves::drawn(&k.id, &p.id)).collect();
    let rows = (((r.height() + 1.0) / CELL.y) as usize).max(1);
    let laid = line_up(&params, rows, &|p, name| wide(ui, p, name));
    if let Some(l) = laid.filter(|l| l.cols as f32 * CELL.x <= r.width() + 1.0) {
        for (x, y, name) in &l.heads {
            let q = Rect::from_min_size(r.min + vec2(*x as f32 * CELL.x, *y as f32 * CELL.y), CELL).shrink2(vec2(4.0, 0.0));
            // Against its first control, not a whole column away from it.
            kit::text(ui.painter(), q, Align2::RIGHT_CENTER, name, fb(12.5), pal().text);
        }
        for ((&p, &(x, y, n)), name) in params.iter().zip(&l.cells).zip(&l.names) {
            let q = Rect::from_min_size(r.min + vec2(x as f32 * CELL.x, y as f32 * CELL.y), vec2(n as f32 * CELL.x, CELL.y));
            if q.intersects(ui.clip_rect()) {
                control_as(app, ui, q, at, s, p, name);
            }
        }
        return;
    }
    let wides: Vec<bool> = params.iter().map(|p| wide(ui, p, &p.label)).collect();
    let fit = |w: f32| grid(&wides, ((w / CELL.x) as usize).max(1));
    let (cells, rows) = fit(r.width());
    let mut draw = |ui: &mut Ui, o: egui::Pos2, cells: &[(usize, usize, usize)]| {
        for (&p, &(x, y, n)) in params.iter().zip(cells) {
            let q = Rect::from_min_size(o + vec2(x as f32 * CELL.x, y as f32 * CELL.y), vec2(n as f32 * CELL.x, CELL.y));
            if q.intersects(ui.clip_rect()) {
                control(app, ui, q, at, s, p);
            }
        }
    };
    if rows as f32 * CELL.y <= r.height() + 1.0 {
        draw(ui, r.min, &cells);
    } else {
        scroll(ui, r.with_max_x(r.right() + 6.0), &App::fold_key(at), |ui, o, w| {
            let (cells, rows) = fit(w);
            draw(ui, o, &cells);
            rows as f32 * CELL.y
        });
    }
}

fn control(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step, p: &Param) {
    control_as(app, ui, r, at, s, p, &p.label);
}

/// A control under a shorter name, for where the rest is plain from what is around it.
pub(crate) fn control_as(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step, p: &Param, name: &str) {
    let c = pal();
    let id = nid("param", &format!("{}|{}", App::fold_key(at), p.id));
    let v = s.params.get(&p.id).copied().unwrap_or(p.def);
    let fx = app.fx.clone();
    let drive = driver(&fx, at, &s.id, &p.id);
    let by = moves::by(&fx, &at.0, &s.id, &p.id);
    let label = Rect::from_min_size(r.min + vec2(2.0, 0.0), vec2(r.width() - 4.0, 15.0));
    kit::text(ui.painter(), label, Align2::CENTER_CENTER, name, f(11.0), if drive.is_some() || by.is_some() { c.mauve } else { mix(c.text, c.dim, 0.5) });
    let say = || {
        let mut t = if p.help.is_empty() { p.label.clone() } else { format!("{}: {}", p.label, p.help) };
        if let Some((_, i, name)) = &drive {
            t += &format!(" Follows the rack knob {}.", if name.is_empty() { format!("{}", i + 1) } else { name.to_string() });
        }
        if let Some(b) = &by {
            t += &format!(" Moved by {}.", b.name);
        }
        t
    };
    let mut set = None;
    let resp = match p.kind.as_str() {
        "switch" => {
            let q = Rect::from_center_size(r.center() + vec2(0.0, 6.0), vec2(38.0, 22.0));
            let b = kit::switch(ui, q, id, v >= 0.5, &p.label);
            if b.clicked() {
                set = Some(if v >= 0.5 { 0.0 } else { 1.0 });
            }
            b
        }
        "pick" => {
            let q = Rect::from_center_size(r.center() + vec2(0.0, 6.0), vec2(r.width() - 8.0, 26.0));
            let b = kit::drop(ui, q, id, &shown(p, v), "", &p.label);
            if b.clicked() {
                let items = p.choices.iter().enumerate().map(|(i, name)| {
                    let (at, id) = (at.clone(), p.id.clone());
                    item(name, move |a| a.set_param(&at, &id, i as f32)).tick(v.round() as usize == i)
                }).collect();
                app.menu = Some(Menu::under(q, items));
            }
            b
        }
        _ => {
            let k = Rect::from_center_size(pos2(r.center().x, r.top() + 29.0), vec2(30.0, 30.0));
            let centre = p.min < 0.0 && p.max > 0.0;
            let (a, got) = kit::knob(ui, k, id, to01(p, v), to01(p, p.def), centre, if s.on { c.accent } else { c.dim }, &p.label);
            if let Some(x) = got {
                set = Some(from01(p, x));
            }
            if let Some(b) = &by {
                moves::mark(app, ui, k, &at.0, b, p);
            }
            let n = Rect::from_min_size(pos2(r.left() + 6.0, r.top() + 44.0), vec2(r.width() - 12.0, 16.0));
            let scale = if by_ear(p) { v.abs().max(p.min) * 0.01 } else { (p.max - p.min) / 200.0 };
            let (b, got) = kit::number(ui, n, id.with("number"), v, (p.min, p.max), p.def, scale, &shown(p, v), &p.label);
            if let Some(x) = got {
                set = Some(x.clamp(p.min, p.max));
            }
            kit::help(&b, say);
            on_right(app, &b, |a| param_menu(a, at, s, p));
            a
        }
    };
    kit::help(&resp, say);
    on_right(app, &resp, |a| param_menu(a, at, s, p));
    if let Some(x) = set.filter(|x| *x != v) {
        app.set_param(at, &p.id, x);
    }
    learnable(app, ui, r.shrink(2.0), learn_target(at, s, p), &format!("{} {}", s.title(&fx.kinds), p.label));
}

/// Height of one device in a rack's list.
const LINE: f32 = 26.0;

/// What a rack holds: a switch and a name for each, opened with a click.
fn contents(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step) {
    let c = pal();
    if s.effects.is_empty() {
        kit::text(ui.painter(), r, Align2::CENTER_CENTER, "Drop a device in here", f(12.0), c.dim);
        return;
    }
    let key = App::fold_key(at);
    crate::browser::list(ui, r, &format!("rack|{key}"), s.effects.len(), LINE, |ui, i, q| {
        let e = &s.effects[i];
        let mut path = at.1.clone();
        path.push(i);
        let to: At = (at.0.clone(), path);
        let name = e.title(&app.fx.kinds).to_string();
        let sw = Rect::from_min_size(q.min, vec2(24.0, q.height()));
        let row = Rect::from_min_max(pos2(sw.right() + 2.0, q.top() + 1.0), pos2(q.right(), q.bottom() - 1.0));
        let on = e.on && s.on;
        let b = kit::icon(ic::POWER, if e.on { "Turn off" } else { "Turn on" }).quiet().ink(if on { c.green } else { c.dim }).show(ui, sw, nid("rack-on", &format!("{key}|{i}")));
        if b.clicked() {
            app.step_on(&to, !e.on);
        }
        let b = ui.interact(row, nid("rack-in", &format!("{key}|{i}")), Sense::click());
        b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if b.hovered() || b.has_focus() {
            kit::edge_for(ui, row, 8.0, &b, None);
        }
        kit::text(ui.painter(), row.shrink2(vec2(8.0, 0.0)), Align2::LEFT_CENTER, &name, f(12.5), if on { c.text } else { c.dim });
        kit::help(&b, || if e.is_plugin() { format!("{name}. Click to show it, double-click for its window.") } else { format!("{name}. Click to show its settings.") });
        if b.double_clicked() && e.is_plugin() {
            app.open_window(&to);
        } else if b.clicked() {
            app.saved.open.insert(inside(&key));
            app.save();
            app.step = Some(to.clone());
        }
        on_right(app, &b, |a| step_menu(a, &to));
    });
}

fn macros(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step) {
    let c = pal();
    let rows = if r.height() >= CELL.y * 2.0 { 2 } else { 1 };
    let cols = MACROS / rows;
    // One row of eight scrolls sideways out of sight on a low panel, so they shrink to fit instead.
    let room = macro_room(ui.painter(), s);
    let w = (r.width() / cols as f32).min((CELL.x * 1.4).max(room));
    let shown_n = if rows == 1 { ((r.width() / room) as usize).clamp(1, MACROS) } else { MACROS };
    let w = if rows == 1 { r.width() / shown_n as f32 } else { w };
    for i in 0..shown_n {
        let m = s.macros.get(i).cloned().unwrap_or_default();
        let q = Rect::from_min_size(r.min + vec2((i % cols.min(shown_n)) as f32 * w, (i / cols) as f32 * CELL.y), vec2(w, CELL.y));
        let param = format!("macro{}", i + 1);
        let id = nid("macro", &format!("{}|{i}", App::fold_key(at)));
        let used = !m.maps.is_empty();
        let name = if m.name.is_empty() { format!("Knob {}", i + 1) } else { m.name.clone() };
        let label = Rect::from_min_size(q.min + vec2(2.0, 0.0), vec2(w - 4.0, 15.0));
        kit::text(ui.painter(), label, Align2::CENTER_CENTER, &name, f(11.0), if used { c.text } else { c.dim });
        let k = Rect::from_center_size(pos2(q.center().x, q.top() + 29.0), vec2(30.0, 30.0));
        let (b, got) = kit::knob(ui, k, id, m.value, 0.0, false, if used && s.on { c.mauve } else { c.dim }, &name);
        kit::text(ui.painter(), Rect::from_min_size(pos2(q.left(), q.top() + 44.0), vec2(w, 16.0)), Align2::CENTER_CENTER, &format!("{:.0}%", m.value * 100.0), f(12.0), if used { c.text } else { c.dim });
        kit::help(&b, || match m.maps.len() {
            0 => format!("{name} moves nothing yet. Right-click a setting inside the rack to tie it here."),
            1 => format!("{name} moves 1 setting"),
            n => format!("{name} moves {n} settings"),
        });
        if let Some(v) = got {
            app.set_param(at, &param, v);
        }
        on_right(app, &b, |_| {
            let (a1, a2, now) = (at.clone(), at.clone(), name.clone());
            vec![
                item("Rename", move |a| {
                    let at = a1.clone();
                    a.dialog = Some(crate::overlay::Dialog::ask("Rename this knob", "", &now, "Rename", move |a, t| {
                        let path = at.1.clone();
                        a.edit_chain(&at.0, |c| c.at_mut(&path).map(|s| {
                            while s.macros.len() <= i {
                                s.macros.push(Macro::default());
                            }
                            s.macros[i].name = t;
                        }).is_some());
                    }));
                }).icon(ic::EDIT),
                item("Untie everything", move |a| {
                    let path = a2.1.clone();
                    a.edit_chain(&a2.0, |c| c.at_mut(&path).and_then(|s| s.macros.get_mut(i)).map(|m| m.maps.clear()).is_some());
                }).icon(ic::CLOSE).when(used),
            ]
        });
        learnable(app, ui, q.shrink(2.0), json!({"do": "param", "chain": at.0, "effect": s.id, "param": param, "value": 0.0}), &name);
    }
    let y = r.top() + rows as f32 * CELL.y + 4.0;
    // With room to spare the devices are listed under the knobs, unless they already stand beside the rack.
    if r.bottom() - y >= LINE * 2.0 && !app.saved.open.contains(&inside(&App::fold_key(at))) {
        contents(app, ui, Rect::from_min_max(pos2(r.left(), y), r.max), at, s);
    } else if r.bottom() - y >= 18.0 {
        let n = s.effects.len();
        let t = if n == 1 { "1 device inside".to_string() } else { format!("{n} devices inside") };
        kit::text(ui.painter(), Rect::from_min_size(pos2(r.left(), y), vec2(r.width(), 18.0)), Align2::LEFT_CENTER, &t, f(12.0), c.dim);
    }
}

fn plugin(app: &mut App, ui: &mut Ui, r: Rect, at: &At, s: &Step, live: Option<&LivePlugin>) {
    let c = pal();
    let open = Rect::from_min_size(r.min + vec2(0.0, 3.0), vec2(r.width(), 28.0));
    let ready = live.is_some_and(|l| l.loaded && l.editor);
    let b = kit::btn("Open window").icon(ic::WINDOW).enabled(ready).show(ui, open, nid("plugin", &App::fold_key(at)));
    if b.clicked() {
        app.open_window(at);
    }
    kit::help(&b, || tip(app, "devices", "Its own window has all of its settings"));
    let maker = app.plugins.plugins.iter().chain(&app.plugins.vst2.plugins).find(|p| p.uid == s.uid).map(|p| p.vendor.clone()).unwrap_or_default();
    let mut y = open.bottom() + 8.0;
    let mut say = |ui: &Ui, t: &str, col: Color32| {
        if y + 16.0 <= r.bottom() + 1.0 && !t.is_empty() {
            let h = para(&ui.painter().with_clip_rect(r.intersect(ui.clip_rect())), pos2(r.left(), y), r.width(), t, f(12.0), col);
            y += h + 4.0;
        }
    };
    match live {
        None => say(ui, if app.plugins.busy() { "Waiting its turn to load" } else if app.running { "Not loaded" } else { "Loads when sound starts" }, c.dim),
        Some(l) if l.failed || !l.error.is_empty() => say(ui, if l.error.is_empty() { "It didn't load." } else { &l.error }, c.red),
        Some(l) if l.loading => say(ui, "Loading", c.yellow),
        Some(l) => {
            if !l.warning.is_empty() {
                say(ui, &l.warning, c.yellow);
            }
            if l.parked == Some(true) {
                say(ui, "Resting until sound comes in", c.teal);
            }
            if let Some(cost) = l.cost {
                say(ui, &format!("Uses {cost:.1}% of the time it has"), if cost > 50.0 { c.red } else if cost > 20.0 { c.peach } else { c.dim });
            }
            if l.latency > 0 && l.rate as f32 > 0.0 {
                say(ui, &format!("Adds {:.1} ms", l.latency as f32 * 1000.0 / l.rate as f32), c.dim);
            }
        }
    }
    say(ui, &maker, c.dim);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(min: f32, max: f32, step: f32, unit: &str) -> Param {
        Param { min, max, step, unit: unit.into(), kind: "number".into(), ..Default::default() }
    }

    #[test]
    fn values_come_back_from_the_knob() {
        for q in [p(20.0, 20000.0, 1.0, "Hz"), p(-60.0, 12.0, 0.1, "dB"), p(0.0, 1.0, 0.0, "")] {
            for x in [0.0, 0.25, 0.5, 1.0] {
                let v = from01(&q, x);
                assert!((to01(&q, v) - x).abs() < 0.01, "{x} came back as {}", to01(&q, v));
            }
        }
    }

    #[test]
    fn values_read_plainly() {
        assert_eq!(shown(&p(20.0, 20000.0, 1.0, "Hz"), 1500.0), "1.5 kHz");
        assert_eq!(shown(&p(-60.0, 12.0, 0.1, "dB"), -0.0001), "0.0 dB");
        assert_eq!(shown(&p(0.0, 100.0, 1.0, "%"), 40.0), "40%");
        assert_eq!(shown(&p(-24.0, 24.0, 1.0, "semitones"), -12.0), "-12 st");
        assert_eq!(shown(&p(12.0, 84.0, 1.0, "note"), 60.0), "C3");
    }

    #[test]
    fn repeated_sets_line_up_under_each_other() {
        let q = |id: &str, label: &str| Param { id: id.into(), label: label.into(), ..Default::default() };
        let mut v = vec![q("dry", "Dry")];
        for (a, b) in [("left", "Left"), ("both", "Both"), ("right", "Right")] {
            v.extend([q(&format!("{a}_on"), &format!("{b} echo on")), q(&format!("{a}_freq"), &format!("{b} filter at")), q(&format!("{a}_pan"), &format!("{b} pan"))]);
        }
        let v: Vec<&Param> = v.iter().collect();
        let l = line_up(&v, 3, &|_, name| name.len() > 8).unwrap();
        assert_eq!(l.heads, [(1, 0, "Left".to_string()), (1, 1, "Both".into()), (1, 2, "Right".into())]);
        assert_eq!(l.names[1..4], ["Echo on", "Filter at", "Pan"]);
        assert_eq!([l.cells[1], l.cells[4], l.cells[7]], [(2, 0, 1), (2, 1, 1), (2, 2, 1)]);
        assert_eq!([l.cells[3], l.cells[9], (l.cols, 0, 0)], [(5, 0, 1), (5, 2, 1), (6, 0, 0)]);
        // Short of room, the third row starts a second block beside the first two.
        let l = line_up(&v, 2, &|_, _| false).unwrap();
        assert_eq!((l.cells[7], l.cols), ((6, 0, 1), 9));
        assert!(line_up(&v[..4], 3, &|_, _| false).is_none());
    }

    #[test]
    fn wide_controls_never_split_across_rows() {
        let (v, rows) = grid(&[false, false, true, true, false], 3);
        assert_eq!(rows, 3);
        assert!(v.iter().all(|&(x, _, n)| x + n <= 3));
        assert_eq!(v[2], (0, 1, 2));
    }

    #[test]
    fn a_copied_rack_keeps_its_lfo_on_its_own_devices() {
        let map = |to: &str| MacroMap { step: to.into(), param: "gain".into(), min: 0.0, max: 1.0 };
        let lfo = Step { kind: "lfo".into(), id: "l".into(), maps: vec![map("old"), map("outside")], ..Default::default() };
        let r = Step { kind: "group".into(), id: "rack".into(), effects: vec![lfo, Step { kind: "eq".into(), id: "old".into(), ..Default::default() }], ..Default::default() };
        let n = fresh(r);
        assert_ne!(n.effects[1].id, "old");
        assert_eq!(n.effects[0].maps[0].step, n.effects[1].id);
        assert_eq!(n.effects[0].maps[1].step, "outside");
    }

    #[test]
    fn a_copied_rack_keeps_its_knobs_tied() {
        let inner = Step { kind: "eq".into(), id: "old".into(), ..Default::default() };
        let r = Step {
            kind: "group".into(),
            id: "rack".into(),
            effects: vec![inner],
            macros: vec![Macro { maps: vec![MacroMap { step: "old".into(), param: "gain".into(), min: 0.0, max: 1.0 }], ..Default::default() }],
            ..Default::default()
        };
        let n = fresh(r);
        assert_ne!(n.effects[0].id, "old");
        assert_eq!(n.macros[0].maps[0].step, n.effects[0].id);
    }

    #[test]
    fn a_rack_is_wide_enough_for_every_name_in_it() {
        let (app, _) = App::demo();
        let mut s = crate::gpu::Stage::new(app, 1440.0, 900.0);
        let id = s.app.ses.returns.iter().find(|r| r.effects.is_empty()).unwrap().id.clone();
        s.app.pick(&id, false, false);
        let named = |kind: &str, label: &str| Step { kind: kind.into(), label: label.into(), on: true, ..Default::default() };
        let title = "(1-3) TLM 103 - MXL 770X + Dynamic Low Cut and Presence";
        let inside_name = "UADx Avalon VT-737sp Tube Channel Strip (mono to stereo)";
        let mut rack = named("group", title);
        rack.effects = vec![named("eq8", inside_name), named("gate", "Gate")];
        s.app.add_step(&id, rack, None);
        let at: At = (s.app.step.clone().unwrap().0, vec![0]);
        // A width saved from before, far too narrow for the names.
        s.app.saved.card_w.insert(App::fold_key(&at), 150.0);
        s.app.saved.open.remove(&inside(&App::fold_key(&at)));
        s.app.saved.devices_h = 420.0;
        s.settle();
        kit::watch_cuts();
        s.settle();
        let cut = kit::take_cuts();
        assert!(!cut.iter().any(|t| t == title || t == inside_name), "cut: {cut:?}");
    }

    #[test]
    fn a_tall_rack_lists_its_devices_and_a_click_opens_one() {
        let (app, _) = App::demo();
        let mut s = crate::gpu::Stage::new(app, 1440.0, 900.0);
        let id = s.app.ses.returns.iter().find(|r| r.effects.is_empty()).unwrap().id.clone();
        s.app.pick(&id, false, false);
        let one = |kind: &str| Step { kind: kind.into(), on: true, ..Default::default() };
        let rack = Step {
            kind: "group".into(),
            on: true,
            effects: vec![one("eq8"), one("gate")],
            macros: vec![Macro { name: "Tone".into(), ..Default::default() }],
            ..Default::default()
        };
        s.app.add_step(&id, rack, None);
        let at: At = (s.app.step.clone().unwrap().0, vec![0]);
        let key = App::fold_key(&at);
        let row = nid("rack-in", &format!("{key}|1"));
        s.app.saved.open.remove(&inside(&key));
        s.app.saved.devices_h = 420.0;
        s.settle();
        let b = s.ctx.read_response(row).expect("a tall rack shows what is in it");
        s.click(b.rect.center());
        s.settle();
        assert_eq!(s.app.step, Some((at.0.clone(), vec![0, 1])));
        assert!(s.app.saved.open.contains(&inside(&key)));
    }
}
