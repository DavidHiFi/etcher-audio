//! Where everything goes, worked out as plain numbers. Every strip reads the same
//! row table, so a row can only ever be at one height across tracks, returns and Main.

use eframe::egui::{pos2, Rect};

pub const GAP: f32 = 8.0;
pub const BAR_H: f32 = 44.0;
pub const STATUS_H: f32 = 28.0;
pub const PANE_MIN: f32 = 168.0;
pub const SIDE_MIN: f32 = 220.0;
pub const SIDE_MAX: f32 = 720.0;
pub const MAIN_W_MIN: f32 = 420.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Want {
    /// Width of the browser, or nothing when it is hidden.
    pub side: Option<f32>,
    pub devices: Option<f32>,
    pub clip: Option<f32>,
    /// The least height the view above the dock can work in.
    pub view_min: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub bar: Rect,
    pub side: Option<Rect>,
    pub view: Rect,
    pub clip: Option<Rect>,
    pub devices: Option<Rect>,
    pub status: Rect,
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
    Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
}

/// Splits the window. Panes hang from the status bar up, so a bottom edge never moves
/// when the splitter above it is dragged.
pub fn frame(win: Rect, w: Want) -> Frame {
    let (l, r) = (win.left() + GAP, win.right() - GAP);
    let bar = rect(win.left(), win.top(), win.right(), win.top() + BAR_H);
    let status = rect(win.left(), win.bottom() - STATUS_H, win.right(), win.bottom());
    let (top, bottom) = (bar.bottom(), status.top());
    let side = w.side.map(|s| {
        let max = (r - l - GAP - MAIN_W_MIN).clamp(SIDE_MIN, SIDE_MAX);
        rect(l, top, l + s.clamp(SIDE_MIN, max), bottom)
    });
    let x = side.map_or(l, |s| s.right() + GAP);
    let panes = w.devices.is_some() as u8 + w.clip.is_some() as u8;
    let room = (bottom - top - w.view_min - GAP * panes as f32).max(0.0);
    // Each pane may use what the view and the other pane's minimum leave.
    let fit = |want: f32, taken: f32, others: f32| want.clamp(PANE_MIN, (room - taken - others).max(PANE_MIN));
    let dev_h = w.devices.map(|h| fit(h, 0.0, if w.clip.is_some() { PANE_MIN } else { 0.0 }));
    let clip_h = w.clip.map(|h| fit(h, dev_h.unwrap_or(0.0), 0.0));
    let mut y = bottom;
    let mut hang = |h: Option<f32>| {
        h.map(|h| {
            let q = rect(x, y - h, r, y);
            y = q.top() - GAP;
            q
        })
    };
    let devices = hang(dev_h);
    let clip = hang(clip_h);
    Frame { bar, side, view: rect(x, top, r, y), clip, devices, status }
}

/// New height for a pane whose top edge was dragged by `dy` (down is positive).
pub fn drag_top(height: f32, dy: f32) -> f32 {
    (height - dy).max(PANE_MIN)
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Show {
    pub clips: bool,
    pub io: bool,
    pub sends: bool,
    pub delay: bool,
    pub mixer: bool,
    pub effort: bool,
    pub loudness: bool,
    /// Folds rows away in a short window so the mixer stays in view.
    pub fold: bool,
    /// The live sound behind the EQ curve.
    pub eq: bool,
}

impl Default for Show {
    fn default() -> Self {
        Show { clips: true, io: true, sends: true, delay: false, mixer: true, effort: true, loudness: true, fold: true, eq: true }
    }
}

pub type Row = (f32, f32);

/// Offsets from the top of a strip.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rows {
    pub head: Row,
    pub slots: Row,
    pub slot_h: f32,
    pub stop: Row,
    pub from: Row,
    pub channel: Row,
    pub to: Row,
    pub sends: Vec<Row>,
    /// How many sends sit side by side.
    pub across: usize,
    pub delay: Row,
    pub volume: Row,
    pub fader: Row,
    pub pan: Row,
    pub number: Row,
    pub solo: Row,
    pub arm: Row,
    pub effort: Row,
    pub height: f32,
}

pub const HEAD_H: f32 = 28.0;
pub const SLOT_H: f32 = 24.0;
pub const FIELD_H: f32 = 24.0;
pub const SEND_H: f32 = 20.0;
pub const MIXER_MIN: f32 = 160.0;
pub const MIXER_MAX: f32 = 720.0;
const RG: f32 = 4.0;
const SECTION: f32 = 8.0;

fn send_rows(n: usize, across: usize) -> usize {
    n.div_ceil(across)
}

fn fixed(show: &Show, returns: usize, across: usize) -> f32 {
    let mut h = HEAD_H + RG;
    if show.clips {
        h += SLOT_H + RG;
    }
    if show.io {
        h += SECTION + 3.0 * FIELD_H + 2.0 * RG;
    }
    if show.sends && returns > 0 {
        h += SECTION + send_rows(returns, across) as f32 * (SEND_H + 2.0) - 2.0;
    }
    if show.delay {
        h += SECTION + FIELD_H;
    }
    if show.effort {
        h += 10.0;
    }
    h + SECTION
}

/// The least height a strip can be drawn in with these sections showing.
pub fn rows_min(show: &Show, returns: usize) -> f32 {
    fixed(show, returns, 2) + if show.clips { SLOT_H } else { 0.0 } + if show.mixer { MIXER_MIN + SECTION } else { 0.0 }
}

/// The rows that fit in height `h`: the least used fold away first, the mixer never does.
pub fn fit(show: &Show, returns: usize, h: f32) -> Show {
    let mut s = *show;
    if s.fold && s.mixer {
        for off in [|s: &mut Show| s.io = false, |s: &mut Show| s.delay = false, |s: &mut Show| s.sends = false, |s: &mut Show| s.clips = false] {
            if rows_min(&s, returns) <= h {
                break;
            }
            off(&mut s);
        }
    }
    s
}

fn whole(h: f32) -> f32 {
    ((h + 0.01) / SLOT_H).floor() * SLOT_H
}

/// Lays the rows out for a strip of height `h`. The mixer keeps the height asked for and
/// the clip slots take what is left; short windows fold the sends in two first.
pub fn rows(h: f32, show: &Show, returns: usize, mixer: f32) -> Rows {
    let least_slots = if show.clips { SLOT_H * 2.0 } else { 0.0 };
    let need = |across| fixed(show, returns, across) + least_slots + if show.mixer { MIXER_MIN + SECTION } else { 0.0 };
    let across = if returns > 8 || need(1) > h { 2 } else { 1 };
    let fix = fixed(show, returns, across);
    let free = (h - fix).max(0.0);
    let (slots_h, mixer_h) = match (show.clips, show.mixer) {
        (true, true) => {
            let most = (free - SECTION - SLOT_H).max(MIXER_MIN);
            let m = mixer.clamp(MIXER_MIN, most);
            // Whole rows only, so no clip is ever sliced through; the mixer takes the rest.
            let s = whole((free - SECTION - m).max(0.0));
            (s, (free - SECTION - s).max(MIXER_MIN))
        }
        (true, false) => (whole(free), 0.0),
        (false, true) => (0.0, (free - SECTION).max(MIXER_MIN)),
        (false, false) => (0.0, 0.0),
    };
    let mut r = Rows { slot_h: SLOT_H, across, height: h, ..Default::default() };
    let mut y = 0.0;
    let mut take = |h: f32, gap: f32| {
        let t = (y, y + h);
        y += h + gap;
        t
    };
    r.head = take(HEAD_H, RG);
    if show.clips {
        r.slots = take(slots_h, RG);
        r.stop = take(SLOT_H, 0.0);
    }
    if show.io {
        take(SECTION, 0.0);
        r.from = take(FIELD_H, RG);
        r.channel = take(FIELD_H, RG);
        r.to = take(FIELD_H, 0.0);
    }
    if show.sends && returns > 0 {
        take(SECTION, 0.0);
        let n = send_rows(returns, across);
        r.sends = (0..n).map(|i| take(SEND_H, if i + 1 < n { 2.0 } else { 0.0 })).collect();
    }
    if show.delay {
        take(SECTION, 0.0);
        r.delay = take(FIELD_H, 0.0);
    }
    if show.mixer {
        take(SECTION, 0.0);
        let m = take(mixer_h, 0.0);
        r.volume = (m.0, m.0 + 22.0);
        r.fader = (m.0 + 28.0, m.1);
        r.pan = (m.0 + 28.0, m.0 + 66.0);
        r.arm = (m.1 - 24.0, m.1);
        r.solo = (m.1 - 52.0, m.1 - 28.0);
        r.number = (m.1 - 80.0, m.1 - 56.0);
    }
    if show.effort {
        r.effort = (h - 6.0, h - 2.0);
    }
    r
}

pub const STRIP_MIN: f32 = 56.0;
pub const STRIP_MAX: f32 = 360.0;
pub const STRIP_STD: f32 = 128.0;
/// The widest a strip grows by itself to fit a name.
pub const STRIP_FIT: f32 = 208.0;
/// Below this a strip drops its text fields and keeps meter, fader and buttons.
pub const NARROW: f32 = 84.0;
/// Main has the longest names to show.
pub const MAIN_STD: f32 = 152.0;

/// A strip is narrow, without text fields, or wide enough for them. In between, every name would be
/// cut off, so a width saved there opens at the `usual` one, which has room for the names.
pub fn strip_width(saved: u32, usual: f32) -> f32 {
    let w = saved as f32;
    if saved == 0 || (NARROW..usual).contains(&w) { usual } else { w.clamp(STRIP_MIN, STRIP_MAX) }
}

/// The width strips side by side share: room for the longest of their names, within reason.
pub fn strip_usual(needs: impl Iterator<Item = f32>) -> f32 {
    needs.fold(STRIP_STD, f32::max).ceil().min(STRIP_FIT)
}

/// The width to keep while an edge is dragged to `w`: it jumps between narrow and usual at the middle.
/// 0 is the usual width, which follows the names.
pub fn strip_dragged(w: f32, usual: f32) -> f32 {
    let w = w.clamp(STRIP_MIN, STRIP_MAX).round();
    if !(NARROW..=usual).contains(&w) { w } else if w < (NARROW + usual) / 2.0 { NARROW - 1.0 } else { 0.0 }
}

/// How many strips from the left fit whole in `room` (never none), and how wide they are together.
pub fn fit_whole(widths: &[f32], room: f32) -> (usize, f32) {
    let (mut n, mut used) = (0, 0.0);
    for &w in widths {
        let next = if n == 0 { w } else { used + GAP + w };
        if n > 0 && next > room + 0.5 {
            break;
        }
        (n, used) = (n + 1, next);
    }
    (n, used)
}

/// What each strip gains so that whole strips fill `room`, when not all of them fit.
pub fn stretch(widths: &[f32], room: f32) -> f32 {
    let (n, used) = fit_whole(widths, room);
    if n < widths.len() { ((room - used) / n as f32).floor().max(0.0) } else { 0.0 }
}

/// How long the sheet under scrolling strips is, so that it can end where a strip starts.
/// `after` is what follows the last strip.
pub fn scroll_len(widths: &[f32], after: f32, room: f32) -> f32 {
    let all = widths.iter().map(|w| w + GAP).sum::<f32>() - if widths.is_empty() { 0.0 } else { GAP } + after;
    if all <= room + 0.5 {
        return all;
    }
    let mut start = 0.0;
    for &w in &widths[..widths.len().saturating_sub(1)] {
        if all - start <= room + 0.5 {
            break;
        }
        start += w + GAP;
    }
    start + room
}

/// The strip start nearest `off`: scrolling strips only ever rests on one.
pub fn rest(widths: &[f32], off: f32) -> f32 {
    let (mut best, mut start) = (0.0f32, 0.0);
    for &w in widths {
        if (start - off).abs() < (best - off).abs() {
            best = start;
        }
        start += w + GAP;
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{vec2, Pos2};

    #[test]
    fn only_whole_strips_show_at_rest() {
        let w = [128.0; 7];
        for room in [300.0, 448.0, 700.0, 940.0] {
            let more = stretch(&w, room);
            let wide = w.map(|x| x + more);
            let (n, used) = fit_whole(&wide, room);
            assert!(used <= room + 0.5 && room - used < n as f32, "{room}: {used}");
            // Wherever it is left, and at the far end, a strip starts at the left edge.
            let end = scroll_len(&wide, GAP + 40.0, room) - room;
            assert_eq!(rest(&wide, end), end);
            assert_eq!(rest(&wide, 70.0) % (128.0 + more + GAP), 0.0);
        }
        assert_eq!(stretch(&w, 2000.0), 0.0);
        assert_eq!(fit_whole(&w, 40.0), (1, 128.0));
    }

    #[test]
    fn no_strip_is_too_thin_for_its_names() {
        assert_eq!([0, 40, 70, 83, 84, 112, 128, 200, 900].map(|w| strip_width(w, STRIP_STD)), [128.0, 56.0, 70.0, 83.0, 128.0, 128.0, 128.0, 200.0, 360.0]);
        assert_eq!([10.0, 70.0, 90.0, 105.0, 106.0, 128.0, 150.4].map(|w| strip_dragged(w, STRIP_STD)), [56.0, 70.0, 83.0, 83.0, 0.0, 0.0, 150.0]);
    }

    #[test]
    fn strips_side_by_side_share_the_width_their_longest_name_needs() {
        assert_eq!(strip_usual([100.0, 90.0].into_iter()), STRIP_STD);
        assert_eq!(strip_usual([100.0, 151.2].into_iter()), 152.0);
        assert_eq!(strip_usual([900.0].into_iter()), STRIP_FIT);
        assert_eq!([0, 83, 112, 140, 200].map(|w| strip_width(w, 152.0)), [152.0, 83.0, 152.0, 152.0, 200.0]);
        assert_eq!([100.0, 130.0, 152.0, 160.0].map(|w| strip_dragged(w, 152.0)), [83.0, 0.0, 0.0, 160.0]);
    }

    fn win(w: f32, h: f32) -> Rect {
        Rect::from_min_size(Pos2::ZERO, vec2(w, h))
    }

    fn want(dev: Option<f32>, clip: Option<f32>) -> Want {
        Want { side: Some(300.0), devices: dev, clip, view_min: 360.0 }
    }

    #[test]
    fn dragging_a_pane_top_moves_only_that_edge() {
        let mut h = 260.0;
        let a = frame(win(1920.0, 1080.0), want(Some(h), None)).devices.unwrap();
        for dy in [-40.0, -40.0, 25.0, -90.0, 300.0, -900.0] {
            h = drag_top(h, dy);
            let f = frame(win(1920.0, 1080.0), want(Some(h), None));
            let d = f.devices.unwrap();
            assert_eq!(d.bottom(), a.bottom(), "the bottom edge moved");
            assert_eq!(f.view.bottom() + GAP, d.top());
            assert!(d.height() >= PANE_MIN && f.view.height() >= 360.0);
        }
    }

    #[test]
    fn both_panes_stack_and_nothing_overlaps_at_any_size() {
        for (w, h) in [(1920.0, 1080.0), (1280.0, 800.0), (2560.0, 1440.0), (1280.0, 780.0)] {
            for (d, c) in [(Some(9000.0), Some(9000.0)), (Some(10.0), None), (None, Some(400.0)), (Some(300.0), Some(200.0)), (None, None)] {
                let f = frame(win(w, h), want(d, c));
                let mut edges = vec![(f.view.top(), f.view.bottom())];
                edges.extend(f.clip.map(|r| (r.top(), r.bottom())));
                edges.extend(f.devices.map(|r| (r.top(), r.bottom())));
                for p in edges.windows(2) {
                    assert_eq!(p[0].1 + GAP, p[1].0);
                }
                assert_eq!(edges.last().unwrap().1, h - STATUS_H);
                assert!(f.view.height() >= 359.9 || (d.is_some() && c.is_some()), "{w}x{h} {d:?} {c:?} leaves {}", f.view.height());
            }
        }
    }

    #[test]
    fn rows_stay_in_order_inside_the_strip() {
        for h in [360.0f32, 430.0, 480.0, 620.0, 700.0, 1000.0] {
            for returns in [0, 2, 6, 11] {
                for show in [Show::default(), Show { delay: true, ..Default::default() }, Show { clips: false, ..Default::default() }, Show { io: false, sends: false, ..Default::default() }] {
                    if h < rows_min(&show, returns) {
                        continue;
                    }
                    let r = rows(h, &show, returns, 260.0);
                    let mut all = vec![r.head];
                    if show.clips { all.extend([r.slots, r.stop]) }
                    if show.io { all.extend([r.from, r.channel, r.to]) }
                    all.extend(r.sends.iter().copied());
                    if show.delay { all.push(r.delay) }
                    all.extend([r.volume, r.pan, r.number, r.solo, r.arm]);
                    for w in all.windows(2) {
                        assert!(w[0].1 <= w[1].0 + 0.01, "{h} {returns} {show:?}: {:?} runs into {:?}", w[0], w[1]);
                    }
                    assert!((r.slots.1 - r.slots.0) % SLOT_H < 0.01, "{h} {returns}: a clip row is cut in two");
                    assert!(r.arm.1 <= h + 0.01, "{h} {returns}: runs {} past the bottom", r.arm.1 - h);
                    assert!(r.sends.len() * r.across >= returns || !show.sends);
                }
            }
        }
    }

    #[test]
    fn a_short_window_keeps_the_mixer_in_view() {
        let all = Show { delay: true, ..Default::default() };
        assert_eq!(fit(&all, 6, 900.0), all);
        for h in [262.0f32, 300.0, 380.0, 440.0] {
            let s = fit(&all, 6, h);
            assert!(s.mixer && rows_min(&s, 6) <= h, "{h}: {s:?}");
        }
        assert_eq!(fit(&Show { fold: false, ..all }, 6, 262.0), Show { fold: false, ..all });
    }

    #[test]
    fn a_taller_mixer_takes_from_the_clips_alone() {
        let s = Show::default();
        let (a, b) = (rows(760.0, &s, 6, 200.0), rows(760.0, &s, 6, 300.0));
        assert_eq!(a.arm, b.arm);
        // clips give up whole rows, so the mixer gets what was asked for to within one of them
        let given = a.stop.0 - b.stop.0;
        assert!((given - 100.0).abs() < SLOT_H && given % SLOT_H == 0.0, "{given}");
        assert_eq!(b.fader.1 - b.fader.0, a.fader.1 - a.fader.0 + given);
    }
}
