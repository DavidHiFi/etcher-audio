//! Glass bubbles: the hover tip and the toast stack. Each is a small owned
//! window with its own copy of the page (`?bubble=1`), so it sits on real
//! Windows acrylic like the pop-ups do, instead of a see-through box drawn
//! inside the page. The tip lets the mouse through; neither takes focus.

use crate::popup::{animations_on, corner_radius, edge_radius_js, glass, hwnd_of, set_layered, work_area};
use serde_json::Value;
use std::time::Instant;
use tao::window::Window;
use windows::Win32::Graphics::Gdi::{RedrawWindow, HRGN, RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW};
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindow, GetWindowLongPtrW, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, GWL_EXSTYLE, GWL_STYLE, GW_HWNDPREV, GW_OWNER, HWND_TOP, LWA_ALPHA, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Tip,
    Toast,
}

/// Where the bubble hangs: the hovered control (tip) or the main window's
/// page (toast), in screen pixels, and the monitor it lands on.
struct Want {
    anchor: (i32, i32, i32, i32),
    work: RECT,
    scale: f64,
}

struct Anim {
    start: Instant,
    ms: u32,
    opening: bool,
    from: (i32, i32),
    to: (i32, i32),
    a0: f64,
}

pub struct Bubble {
    pub window: Window,
    pub view: wry::WebView,
    kind: Kind,
    ready: bool,
    queued: Option<String>,
    seq: u64,
    /// A show is wanted: between a show request and the next hide.
    live: bool,
    want: Option<Want>,
    /// What the page measured, in its CSS pixels.
    css: (f64, f64),
    pub shown: bool,
    rect: (i32, i32, i32, i32),
    dy: i32,
    ms: u32,
    alpha: f64,
    anim: Option<Anim>,
    test: bool,
    zoom: f64,
}

impl Bubble {
    pub fn new(window: Window, view: wry::WebView, kind: Kind, test: bool, dark: bool) -> Bubble {
        let hwnd = hwnd_of(&window);
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS).0 as isize);
            let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) | WS_EX_NOACTIVATE.0 as isize;
            if kind == Kind::Tip {
                // Layered and transparent: the mouse goes straight through to
                // whatever is under the tip, so it never steals the hover.
                ex |= (WS_EX_LAYERED | WS_EX_TRANSPARENT).0 as isize;
            }
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
            if kind == Kind::Tip {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            }
            let _ = SetWindowPos(hwnd, HWND::default(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        }
        glass(hwnd, dark);
        Bubble {
            window,
            view,
            kind,
            ready: false,
            queued: None,
            seq: 0,
            live: false,
            want: None,
            css: (0.0, 0.0),
            shown: false,
            rect: (0, 0, 0, 0),
            dy: 0,
            ms: 0,
            alpha: 0.0,
            anim: None,
            test,
            zoom: 1.0,
        }
    }

    pub fn set_dark(&self, dark: bool) {
        glass(hwnd_of(&self.window), dark);
    }

    pub fn loaded(&mut self) {
        self.ready = true;
        if self.zoom != 1.0 {
            let _ = self.view.evaluate_script(&edge_radius_js(self.zoom));
        }
        if let Some(js) = self.queued.take() {
            let _ = self.view.evaluate_script(&js);
        }
    }

    fn eval(&mut self, js: String) {
        if self.ready {
            let _ = self.view.evaluate_script(&js);
        } else {
            self.queued = Some(js);
        }
    }

    pub fn set_zoom(&mut self, z: f64) {
        if (z - self.zoom).abs() < 1e-6 {
            return;
        }
        self.zoom = z;
        let _ = self.view.zoom(z);
        if self.ready {
            let _ = self.view.evaluate_script(&edge_radius_js(z));
        }
        // A tip belongs to one spot on the page, which just moved.
        if self.kind == Kind::Tip {
            self.hide(false);
        } else if self.live {
            self.hide(false);
        }
    }

    /// `{"t":"tip",text,anchor:{x,y,w,h},ms,root}` from the main page or the
    /// pop-up page; `origin` is the window whose page sent it.
    pub fn show_tip(&mut self, main: &Window, origin: &Window, v: &Value) {
        let text = v["text"].as_str().unwrap_or("").trim();
        if text.is_empty() || !main.is_visible() || main.is_minimized() {
            self.hide(false);
            return;
        }
        let s = origin.scale_factor() * self.zoom;
        let ip = origin.inner_position().map(|p| (p.x, p.y)).unwrap_or((0, 0));
        let a = &v["anchor"];
        let px = |k: &str| (a[k].as_f64().unwrap_or(0.0) * s).round() as i32;
        let anchor = (ip.0 + px("x"), ip.1 + px("y"), px("w").max(1), px("h").max(1));
        let (cx, cy) = (anchor.0 + anchor.2 / 2, anchor.1 + anchor.3 / 2);
        let scale = monitor_scale(main, cx, cy).unwrap_or(origin.scale_factor()) * self.zoom;
        let data = Value::String(text.chars().take(400).collect());
        self.request(Want { anchor, work: work_area(cx, cy), scale }, v, "tip", &data);
    }

    /// `{"t":"toast",items:[{id,kind,msg,act}],ms,root}` from the main page.
    /// No items closes it.
    pub fn show_toast(&mut self, main: &Window, v: &Value) {
        let items = v["items"].as_array().map(|a| a.len()).unwrap_or(0);
        if items == 0 || !main.is_visible() || main.is_minimized() {
            self.hide(true);
            return;
        }
        let Some(want) = main_want(main, self.zoom) else { return };
        let data = Value::Array(v["items"].as_array().cloned().unwrap_or_default().into_iter().take(8).collect());
        self.request(want, v, "toast", &data);
    }

    fn request(&mut self, want: Want, v: &Value, kind: &str, data: &Value) {
        // Fading out, or moving to another monitor: start clean.
        let other_monitor = self.want.as_ref().map_or(false, |w| w.work != want.work);
        if self.anim.as_ref().map_or(false, |a| !a.opening) || (self.shown && other_monitor) {
            self.hide_now();
        }
        if !self.shown {
            // Park the hidden window on the monitor it will show on, so any
            // change of screen scale lands before the page measures.
            let w = want.work;
            self.set_rect(w.left, w.top, (w.right - w.left).min(900), (w.bottom - w.top).min(600));
            self.ms = if animations_on() { v["ms"].as_u64().unwrap_or(0).min(600) as u32 } else { 0 };
        }
        self.seq += 1;
        self.live = true;
        self.want = Some(want);
        let root = serde_json::to_string(&v["root"]).unwrap_or_else(|_| "null".into());
        let data = serde_json::to_string(data).unwrap_or_else(|_| "null".into());
        let r = corner_radius() as f64 / self.zoom.max(0.1);
        self.eval(format!("window.bubbleSet&&bubbleSet({},'{kind}',{data},{root},{r:.3})", self.seq));
    }

    /// `{"t":"bubble-ready",seq,w,h}`: the page has laid out what it shows.
    /// `over` is the window the bubble has to sit just above.
    pub fn ready(&mut self, v: &Value, over: HWND) {
        if !self.live || v["seq"].as_u64() != Some(self.seq) {
            return;
        }
        self.css = (v["w"].as_f64().unwrap_or(120.0), v["h"].as_f64().unwrap_or(32.0));
        self.place(over);
    }

    fn place(&mut self, over: HWND) {
        let Some(r) = self.want.as_ref() else { return };
        let (wk, s, a) = (r.work, r.scale, r.anchor);
        let w = ((self.css.0 * s).ceil() as i32).clamp(8, (wk.right - wk.left).max(8));
        let h = ((self.css.1 * s).ceil() as i32).clamp(8, (wk.bottom - wk.top).max(8));
        let m = (4.0 * s).round() as i32;
        let (x, y, dy) = match self.kind {
            Kind::Tip => {
                let gap = (8.0 * s).round() as i32;
                let slide = ((4.0 * s).round() as i32).max(1);
                let below = a.1 + a.3 + gap;
                if below + h <= wk.bottom - m {
                    (a.0 + a.2 / 2 - w / 2, below, -slide)
                } else {
                    (a.0 + a.2 / 2 - w / 2, a.1 - gap - h, slide)
                }
            }
            Kind::Toast => {
                let inset = (16.0 * s).round() as i32;
                (a.0 + a.2 - inset - w, a.1 + a.3 - inset - h, ((8.0 * s).round() as i32).max(1))
            }
        };
        let x = x.clamp(wk.left + m, (wk.right - w - m).max(wk.left));
        let y = y.clamp(wk.top + m, (wk.bottom - h - m).max(wk.top));
        if self.shown {
            if let Some(an) = self.anim.as_mut() {
                // Still opening: aim the slide at the new spot.
                let d = (an.to.0 - an.from.0, an.to.1 - an.from.1);
                an.to = (x, y);
                an.from = (x - d.0, y - d.1);
                self.rect = (x, y, w, h);
                self.set_size(w, h);
            } else {
                self.set_rect(x, y, w, h);
                self.settle();
            }
            self.raise(over);
            return;
        }
        self.show_at(x, y, w, h, dy, over);
    }

    fn show_at(&mut self, x: i32, y: i32, w: i32, h: i32, dy: i32, over: HWND) {
        let hwnd = hwnd_of(&self.window);
        // With motion off it still waits two frames unseen, so the first
        // frame shown is the new text and never the last one.
        let (ms, dy) = if self.ms > 0 { (self.ms * 4 / 5, dy) } else { (30, 0) };
        self.rect = (x, y, w, h);
        self.dy = dy;
        set_layered(hwnd, true);
        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
        }
        self.alpha = 0.0;
        self.set_rect(x, y + dy, w, h);
        self.raise(over);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        self.shown = true;
        self.anim = Some(Anim { start: Instant::now(), ms, opening: true, from: (x, y + dy), to: (x, y), a0: 0.0 });
    }

    /// Close it, with a short fade when motion is on and `animate` is set.
    pub fn hide(&mut self, animate: bool) {
        self.live = false;
        if !self.shown {
            if !animate && self.anim.is_some() {
                self.hide_now();
            }
            return;
        }
        let ms = self.ms * 3 / 5;
        if animate && ms > 0 {
            let hwnd = hwnd_of(&self.window);
            set_layered(hwnd, true);
            let (x, y) = (self.rect.0, self.rect.1);
            let back = self.dy * 3 / 4;
            self.anim = Some(Anim { start: Instant::now(), ms, opening: false, from: (x, y), to: (x, y + back), a0: self.alpha.max(0.01) });
            self.shown = false;
        } else {
            self.hide_now();
        }
    }

    fn hide_now(&mut self) {
        let hwnd = hwnd_of(&self.window);
        self.anim = None;
        self.shown = false;
        self.alpha = 0.0;
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        if self.kind == Kind::Toast {
            set_layered(hwnd, false);
        }
    }

    /// One animation frame. True while the loop should keep waking quickly.
    pub fn step(&mut self) -> bool {
        let Some(an) = self.anim.as_ref() else { return false };
        let hwnd = hwnd_of(&self.window);
        let t = (an.start.elapsed().as_secs_f64() * 1000.0 / an.ms.max(1) as f64).min(1.0);
        let e = if an.opening { 1.0 - (1.0 - t).powi(3) } else { t * t };
        let x = an.from.0 + ((an.to.0 - an.from.0) as f64 * e).round() as i32;
        let y = an.from.1 + ((an.to.1 - an.from.1) as f64 * e).round() as i32;
        let alpha = if an.opening { e } else { an.a0 * (1.0 - e) };
        let (opening, done) = (an.opening, t >= 1.0);
        unsafe {
            let _ = SetWindowPos(hwnd, HWND::default(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), (alpha * 255.0).round() as u8, LWA_ALPHA);
        }
        self.alpha = alpha;
        if done {
            self.anim = None;
            if !opening {
                self.hide_now();
            } else if self.kind == Kind::Tip {
                // The slide moved a layered window; the page inside can stay
                // drawn where the slide began, so glass showed past the edge.
                self.settle();
            } else if self.kind == Kind::Toast {
                // At rest the toast is a plain window again; the tip stays
                // layered (fully opaque) so the mouse keeps passing through.
                set_layered(hwnd, false);
            }
        }
        self.anim.is_some()
    }

    /// The main window moved or changed size. The tip goes; the toast
    /// follows the window's corner.
    pub fn main_moved(&mut self, main: &Window, over: HWND) {
        match self.kind {
            Kind::Tip => self.hide(false),
            Kind::Toast if self.live => {
                if let Some(w) = main_want(main, self.zoom) {
                    self.want = Some(w);
                    self.place(over);
                }
            }
            Kind::Toast => {}
        }
    }

    pub fn is_up(&self) -> bool {
        self.shown || self.anim.is_some() || self.live
    }

    /// A click on a toast may have made it the foreground window: hand the
    /// keyboard back to the main window.
    pub fn give_back_focus(&self) {
        if self.test {
            return;
        }
        let hwnd = hwnd_of(&self.window);
        unsafe {
            if GetForegroundWindow() == hwnd {
                if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
                    let _ = SetForegroundWindow(owner);
                }
            }
        }
    }

    /// Sit just above `over` (the main window or an open pop-up), never at
    /// the top of the whole desktop over someone else's window.
    fn raise(&self, over: HWND) {
        let me = hwnd_of(&self.window);
        unsafe {
            let prev = GetWindow(over, GW_HWNDPREV).unwrap_or_default();
            if prev == me {
                return;
            }
            let topmost = !prev.is_invalid() && GetWindowLongPtrW(prev, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0;
            let after = if prev.is_invalid() || topmost { HWND_TOP } else { prev };
            let _ = SetWindowPos(me, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    fn set_rect(&self, x: i32, y: i32, w: i32, h: i32) {
        unsafe {
            let _ = SetWindowPos(hwnd_of(&self.window), HWND::default(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        self.fit_view(w, h);
    }

    fn set_size(&self, w: i32, h: i32) {
        unsafe {
            let _ = SetWindowPos(hwnd_of(&self.window), HWND::default(), 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        self.fit_view(w, h);
    }

    /// Fit the page to where the window really is now and draw it again, so
    /// the page and the glass under it line up exactly.
    fn settle(&self) {
        let (x, y, w, h) = self.rect;
        // A one-pixel size bump makes the page's host take its place and size
        // again from the window (a plain move does not), then back to exact.
        self.set_rect(x, y, w, h + 1);
        self.set_rect(x, y, w, h);
        unsafe {
            let _ = RedrawWindow(hwnd_of(&self.window), None, HRGN::default(),
                RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW | RDW_FRAME);
        }
    }

    fn fit_view(&self, w: i32, h: i32) {
        let _ = self.view.set_bounds(wry::Rect {
            position: wry::dpi::PhysicalPosition::new(0, 0).into(),
            size: wry::dpi::PhysicalSize::new(w.max(1) as u32, h.max(1) as u32).into(),
        });
    }
}

/// The main window's page area on screen, for the toast corner.
fn main_want(main: &Window, zoom: f64) -> Option<Want> {
    let ip = main.inner_position().ok()?;
    let sz = main.inner_size();
    let anchor = (ip.x, ip.y, sz.width as i32, sz.height as i32);
    let (cx, cy) = (anchor.0 + (anchor.2 - 48).max(0), anchor.1 + (anchor.3 - 48).max(0));
    Some(Want { anchor, work: work_area(cx, cy), scale: main.scale_factor() * zoom })
}

fn monitor_scale(main: &Window, x: i32, y: i32) -> Option<f64> {
    main.available_monitors()
        .find(|m| {
            let (p, s) = (m.position(), m.size());
            x >= p.x && x < p.x + s.width as i32 && y >= p.y && y < p.y + s.height as i32
        })
        .map(|m| m.scale_factor())
}
