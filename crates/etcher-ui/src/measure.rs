//! The pictures on the Spectrum and Tuner devices.

use crate::app::{nid, App, At};
use crate::kit;
use crate::model::Step;
use crate::theme::{f, fb, mix, pal};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Mesh, Pos2, Rect, Sense, Shape, Stroke, Ui};
use etcher_fx::measure::{hz_at, x_of, Shot, FLOOR};
use std::sync::Arc;

/// The picture's usual width beside its controls.
pub const WIDTH: f32 = 312.0;

pub fn has(kind: &str) -> bool {
    matches!(kind, "spectrum" | "tuner")
}

/// Splits a device's body into its picture and its controls.
pub fn split(r: Rect, cell: f32) -> (Rect, Rect) {
    if r.width() < cell * 2.0 + 180.0 {
        // Too narrow to sit side by side.
        let y = r.top() + (r.height() * 0.5).round();
        return (r.with_max_y(y - 4.0), r.with_min_y(y + 4.0));
    }
    let cols = ((r.width() - 260.0) / cell).floor().clamp(2.0, 4.0);
    let x = r.right() - cols * cell;
    (r.with_max_x(x - 8.0), r.with_min_x(x))
}

/// The name the engine sends a step's readings under.
pub fn step_key(path: &[usize], s: &Step) -> String {
    if s.id.is_empty() { path.iter().map(usize::to_string).collect::<Vec<_>>().join(".") } else { s.id.clone() }
}

pub fn show(app: &App, ui: &mut Ui, r: Rect, at: &At, s: &Step) {
    let step = step_key(&at.1, s);
    let shot = app.shots.get(&(at.0.clone(), step)).cloned().unwrap_or_default();
    let fx = app.fx.clone();
    let kind = fx.kinds.iter().find(|k| k.id == s.kind);
    let v = |id: &str| s.params.get(id).copied().unwrap_or_else(|| kind.and_then(|k| k.params.iter().find(|p| p.id == id)).map_or(0.0, |p| p.def));
    let key = App::fold_key(at);
    if s.kind == "tuner" { tuner(ui, r, &key, &shot, &v) } else { spectrum(ui, r, &key, &shot, &v) }
}

const SHARP: [&str; 12] = ["C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B"];
const FLAT: [&str; 12] = ["C", "D♭", "D", "E♭", "E", "F", "G♭", "G", "A♭", "A", "B♭", "B"];

/// The nearest note, its octave, and how many cents away it is. Middle C is C3.
pub fn note(hz: f32, a: f32, flats: bool) -> (&'static str, i32, f32) {
    let n = 69.0 + 12.0 * (hz / a).log2();
    let near = n.round();
    let i = near as i32;
    let names = if flats { FLAT } else { SHARP };
    (names[i.rem_euclid(12) as usize], i.div_euclid(12) - 2, (n - near) * 100.0)
}

fn pitch(hz: f32) -> String {
    if hz >= 1000.0 { format!("{:.2} kHz", hz / 1000.0) } else { format!("{hz:.1} Hz") }
}

fn cents(c: f32) -> String {
    let c = c.round() as i32;
    format!("{c:+} cent{}", if c.abs() == 1 { "" } else { "s" })
}

fn tone(hz: f32, db: f32) -> String {
    let (n, o, _) = note(hz, 440.0, false);
    format!("{n}{o}   {}   {db:.1} dB", pitch(hz))
}

pub fn frame(ui: &Ui, r: Rect) {
    let c = pal();
    ui.painter().rect(r, kit::cr(kit::r_row()), c.crust, Stroke::new(2.0, c.s1), egui::StrokeKind::Inside);
}

// ---- spectrum ----

/// Labels along the bottom for one spacing.
pub(crate) fn marks(scale: usize) -> Vec<(f32, String)> {
    match scale {
        1 => (1..5).map(|k| (k as f32 * 4000.0, format!("{}k", k * 4))).collect(),
        2 => (0..9).map(|o| (440.0 * 2f32.powf(((o + 2) * 12 - 69) as f32 / 12.0), format!("C{o}"))).filter(|m| m.0 > 20.0 && m.0 < 20_000.0).collect(),
        _ => [(50.0, "50"), (100.0, "100"), (200.0, "200"), (500.0, "500"), (1000.0, "1k"), (2000.0, "2k"), (5000.0, "5k"), (10_000.0, "10k")].map(|(h, s)| (h, s.to_string())).into(),
    }
}

/// The level at the top of the picture when it follows the sound. It rises at once
/// and only comes down when there is plenty of room, so it doesn't bob.
fn follow(top: f32, loud: f32) -> f32 {
    if loud > top - 3.0 || loud < top - 24.0 {
        (((loud + 3.0) / 12.0).ceil() * 12.0).clamp(-60.0, 24.0)
    } else {
        top
    }
}

fn spectrum(ui: &mut Ui, r: Rect, key: &str, shot: &Shot, v: &dyn Fn(&str) -> f32) {
    let c = pal();
    let scale = v("scale") as usize;
    frame(ui, r);
    let plot = Rect::from_min_max(r.min + vec2(38.0, 26.0), r.max - vec2(10.0, 20.0));
    if plot.width() < 60.0 || plot.height() < 24.0 {
        return;
    }
    let id = nid("spectrum", key);
    let (top, bottom) = if v("auto") >= 0.5 {
        let loud = shot.curve.iter().copied().fold(FLOOR, f32::max);
        let was = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
        let want = if loud <= -90.0 { was } else { follow(was, loud) };
        ui.data_mut(|d| d.insert_temp(id, want));
        let t = ui.ctx().animate_value_with_time(id.with("top"), want, kit::motion(0.25));
        (t, t - 84.0)
    } else {
        (v("top"), v("bottom").min(v("top") - 10.0))
    };
    let x = |i: usize| plot.left() + plot.width() * i as f32 / (shot.curve.len().max(2) - 1) as f32;
    let y = |db: f32| plot.top() + plot.height() * ((top - db) / (top - bottom)).clamp(0.0, 1.0);
    let p = ui.painter().with_clip_rect(r.shrink(2.0).intersect(ui.clip_rect()));
    let grid = Stroke::new(1.0, mix(c.crust, c.s1, 0.6));

    let every = [6.0, 12.0, 24.0, 48.0].into_iter().find(|e| plot.height() * e / (top - bottom) >= 18.0).unwrap_or(48.0);
    let mut db = (top / every).floor() * every;
    while db >= bottom {
        p.hline(plot.x_range(), y(db).round() + 0.5, grid);
        kit::text(&p, Rect::from_center_size(pos2(r.left() + 20.0, y(db)), vec2(32.0, 14.0)), Align2::RIGHT_CENTER, &format!("{db:.0}"), f(10.5), c.dim);
        db -= every;
    }
    let mut free = plot.left() - 10.0;
    for (hz, name) in marks(scale) {
        let at = plot.left() + plot.width() * x_of(scale, hz);
        p.vline(at.round() + 0.5, plot.y_range(), grid);
        let w = kit::width(&p, &name, f(10.5)) + 2.0;
        if at - w / 2.0 > free && at + w / 2.0 < r.right() - 4.0 {
            kit::text(&p, Rect::from_center_size(pos2(at, plot.bottom() + 10.0), vec2(w, 14.0)), Align2::CENTER_CENTER, &name, f(10.5), c.dim);
            free = at + w / 2.0 + 6.0;
        }
    }

    if v("view") as usize == 1 {
        let n = ((plot.width() / 7.0) as usize).clamp(8, 64);
        let w = plot.width() / n as f32;
        for b in 0..n {
            let part = |l: &[f32]| l.iter().skip(b * l.len() / n).take((l.len() / n).max(1)).copied().fold(FLOOR, f32::max);
            let left = plot.left() + b as f32 * w;
            if !shot.curve.is_empty() {
                let bar = Rect::from_min_max(pos2(left + 1.0, y(part(&shot.curve))), pos2(left + w - 1.0, plot.bottom()));
                p.rect_filled(bar, 1.0, mix(c.accent, c.accent2, b as f32 / n as f32));
            }
            if !shot.peaks.is_empty() {
                p.hline(left + 1.0..=left + w - 1.0, y(part(&shot.peaks)), Stroke::new(2.0, c.dim));
            }
        }
    } else if shot.curve.len() > 1 {
        let line: Vec<Pos2> = shot.curve.iter().enumerate().map(|(i, &d)| pos2(x(i), y(d))).collect();
        let mut m = Mesh::default();
        let under = mix(c.crust, c.accent, 0.28);
        for (i, q) in line.iter().enumerate() {
            m.colored_vertex(*q, under);
            m.colored_vertex(pos2(q.x, plot.bottom()), under);
            if i > 0 {
                let k = i as u32 * 2;
                m.add_triangle(k - 2, k - 1, k);
                m.add_triangle(k - 1, k, k + 1);
            }
        }
        p.add(Shape::mesh(m));
        if shot.peaks.len() == line.len() {
            p.add(Shape::line(shot.peaks.iter().enumerate().map(|(i, &d)| pos2(x(i), y(d))).collect(), Stroke::new(1.5, c.dim)));
        }
        p.add(Shape::line(line, Stroke::new(2.0, c.accent)));
    }

    // What is under the pointer, or else the loudest tone.
    let e = ui.interact(plot, id.with("plot"), Sense::hover());
    let head = Rect::from_min_max(r.min + vec2(12.0, 5.0), pos2(r.right() - 12.0, r.top() + 23.0));
    let over = e.hover_pos().filter(|_| !shot.curve.is_empty());
    let (say, col) = if let Some(q) = over {
        let t = ((q.x - plot.left()) / plot.width()).clamp(0.0, 1.0);
        let d = shot.curve[(t * (shot.curve.len() - 1) as f32).round() as usize];
        p.vline(q.x, plot.y_range(), Stroke::new(1.0, c.text));
        (tone(hz_at(scale, t).max(1.0), d), c.text)
    } else if shot.hz > 0.0 {
        (format!("Loudest   {}", tone(shot.hz, shot.db)), c.text)
    } else {
        ("No sound".into(), c.dim)
    };
    kit::text(&p, head, Align2::LEFT_CENTER, &say, f(12.0), col);
}

// ---- tuner ----

/// Seconds of pitch kept for the history view.
const KEEP: f64 = 6.0;

fn tuner(ui: &mut Ui, r: Rect, key: &str, shot: &Shot, v: &dyn Fn(&str) -> f32) {
    let c = pal();
    frame(ui, r);
    let id = nid("tuner", key);
    let now = ui.input(|i| i.time);
    let heard = (shot.hz > 0.0).then(|| note(shot.hz, v("reference").max(1.0), v("names") >= 0.5));
    let close = v("close").max(0.1);
    let good = heard.is_some_and(|n| n.2.abs() <= close);
    let col = if heard.is_none() { c.dim } else if good { c.green } else { c.yellow };

    // The note on the left, how far out it is on the right, the picture below.
    let big = (r.height() * 0.32).clamp(22.0, 64.0);
    let head = Rect::from_min_max(r.min + vec2(14.0, 8.0), pos2(r.right() - 14.0, r.top() + 12.0 + big));
    let p = ui.painter().with_clip_rect(r.shrink(2.0).intersect(ui.clip_rect()));
    match heard {
        Some((n, o, by)) => {
            kit::text(&p, head, Align2::LEFT_CENTER, &format!("{n}{o}"), fb(big * 0.85), col);
            let half = head.with_min_x(head.center().x);
            let (a, b) = (half.with_max_y(half.center().y), half.with_min_y(half.center().y));
            kit::text(&p, a, Align2::RIGHT_CENTER, &if good { "In tune".to_string() } else { cents(by) }, fb(13.0), col);
            kit::text(&p, b, Align2::RIGHT_CENTER, &pitch(shot.hz), f(12.0), c.dim);
        }
        None => {
            kit::text(&p, head, Align2::LEFT_CENTER, "Play a note", fb(16.0), c.dim);
        }
    }
    let area = Rect::from_min_max(pos2(r.left() + 14.0, head.bottom() + 6.0), r.max - vec2(14.0, 10.0));
    if area.height() < 20.0 || area.width() < 60.0 {
        return;
    }
    let by = heard.map(|n| n.2);
    let band = mix(c.crust, c.green, 0.22);
    match v("view") as usize {
        1 => strobe(ui, &p, area, id, by, col),
        2 => {
            let mut past: Arc<Vec<(f64, Option<f32>)>> = ui.data(|d| d.get_temp(id)).unwrap_or_default();
            if past.last().is_none_or(|l| now - l.0 >= 0.03) {
                let l = Arc::make_mut(&mut past);
                l.push((now, by));
                l.retain(|q| now - q.0 <= KEEP);
                ui.data_mut(|d| d.insert_temp(id, past.clone()));
            }
            let y = |b: f32| area.center().y - area.height() * b / 100.0;
            p.rect_filled(Rect::from_x_y_ranges(area.x_range(), y(close)..=y(-close)), 0.0, band);
            for b in [-50.0, 0.0, 50.0] {
                p.hline(area.x_range(), y(b), Stroke::new(1.0, c.s1));
            }
            let x = |t: f64| area.right() - area.width() * ((now - t) / KEEP) as f32;
            for run in past.split(|q| q.1.is_none()) {
                // A jump to another note starts a new line instead of a tall streak.
                for run in run.chunk_by(|a, b| (a.1.unwrap() - b.1.unwrap()).abs() < 40.0).filter(|l| l.len() > 1) {
                    p.add(Shape::line(run.iter().map(|q| pos2(x(q.0), y(q.1.unwrap()))).collect(), Stroke::new(2.0, c.accent)));
                }
            }
        }
        _ => {
            let x = |b: f32| area.center().x + (area.width() - 24.0) * b / 100.0;
            let bar = Rect::from_min_max(area.min, pos2(area.right(), area.bottom() - 16.0));
            p.rect_filled(Rect::from_x_y_ranges(x(-close)..=x(close), bar.y_range()), 2.0, band);
            for b in (-50..=50).step_by(10) {
                let tall = if b % 50 == 0 { 1.0 } else { 0.45 };
                p.vline(x(b as f32), bar.bottom() - bar.height() * tall..=bar.bottom(), Stroke::new(1.5, c.s2));
                if b % 50 == 0 {
                    kit::text(&p, Rect::from_center_size(pos2(x(b as f32), area.bottom() - 6.0), vec2(28.0, 14.0)), Align2::CENTER_CENTER, &format!("{b:+}").replace("+0", "0"), f(10.5), c.dim);
                }
            }
            if let Some(b) = by {
                let b = ui.ctx().animate_value_with_time(id.with("needle"), b, kit::motion(0.08));
                p.rect_filled(Rect::from_center_size(pos2(x(b), bar.center().y), vec2(4.0, bar.height())), 2.0, col);
            }
        }
    }
}

/// Stripes that slide right when sharp, left when flat, and stand still in tune.
fn strobe(ui: &Ui, p: &egui::Painter, r: Rect, id: egui::Id, by: Option<f32>, col: Color32) {
    const STRIPE: f32 = 28.0;
    let mut slid = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
    if let Some(b) = by.filter(|b| b.abs() > 0.1) {
        slid = (slid + b * 6.0 * ui.input(|i| i.stable_dt).min(0.1)).rem_euclid(STRIPE);
        ui.data_mut(|d| d.insert_temp(id, slid));
        ui.ctx().request_repaint();
    }
    let c = pal();
    let lit = if by.is_some() { col } else { c.s1 };
    let p = p.with_clip_rect(r.intersect(p.clip_rect()));
    let mut x = r.left() - STRIPE + slid;
    while x < r.right() {
        p.rect_filled(Rect::from_min_size(pos2(x, r.top()), vec2(STRIPE / 2.0, r.height())), 0.0, lit);
        x += STRIPE;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_named_like_the_piano() {
        assert_eq!((note(440.0, 440.0, false).0, note(440.0, 440.0, false).1), ("A", 3));
        let (n, o, by) = note(261.63, 440.0, false);
        assert!((n, o) == ("C", 3) && by.abs() < 0.1);
        assert_eq!(note(466.16, 440.0, true).0, "B♭");
        assert!((note(442.0, 440.0, false).2 - 7.85).abs() < 0.05);
    }

    #[test]
    fn the_height_follows_without_bobbing() {
        let t = follow(0.0, -40.0);
        assert_eq!(t, -36.0);
        for loud in [-41.0, -45.0, -58.0] {
            assert_eq!(follow(t, loud), t);
        }
        assert!(follow(t, -10.0) >= -10.0 + 3.0 - 0.01);
    }

    #[test]
    fn the_picture_and_controls_never_overlap() {
        for w in [150.0, 300.0, 348.0, 420.0, 568.0, 900.0] {
            let r = Rect::from_min_size(pos2(5.0, 5.0), vec2(w, 200.0));
            let (a, b) = split(r, 84.0);
            assert!(!a.intersects(b) && r.contains_rect(a) && r.contains_rect(b), "{w}");
            assert!(a.width() >= 142.0, "{w}: {}", a.width());
        }
    }
}
