//! The pop-up host. One hidden window is kept warm with its own copy of the
//! page (`?popup=1`). Menus, pick lists, the Apps and Health panels,
//! Preferences and dialogs open in it, so they sit on real Windows acrylic
//! instead of a blur drawn inside the page.

use serde_json::Value;
use std::ffi::c_void;
use std::time::{Duration, Instant};
use tao::platform::windows::WindowExtWindows;
use tao::window::Window;
use windows::core::{s, w, HSTRING, Interface, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_TRANSITIONS_FORCEDISABLED,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWMWINDOWATTRIBUTE,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    DefSubclassProc, SetWindowSubclass, FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog, IShellItem, SHCreateItemFromParsingName,
    FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindow, GetWindowLongPtrW, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, SystemParametersInfoW, GWL_EXSTYLE, GWL_STYLE, LWA_ALPHA, SPI_GETCLIENTAREAANIMATION,
    GW_OWNER, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW,
    SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
    WS_EX_LAYERED, WS_POPUP,
};

/// Every kind the page may open, and which of them close when the owner
/// clicks anywhere else.
const KINDS: &[&str] = &["menu", "select", "apps", "stat", "dopt", "prefs", "dialog"];
fn transient(kind: &str) -> bool {
    matches!(kind, "menu" | "select" | "apps" | "stat" | "dopt")
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    Below,
    Above,
    Point,
    Center,
}

struct Req {
    anchor: (i32, i32, i32, i32),
    main: (i32, i32, i32, i32),
    work: RECT,
    scale: f64,
    place: Place,
    right: bool,
}

struct Anim {
    start: Instant,
    ms: u32,
    opening: bool,
    from: (i32, i32),
    to: (i32, i32),
}

pub struct Pop {
    pub window: Window,
    pub view: wry::WebView,
    pub ready: bool,
    queued: Option<String>,
    pub kind: String,
    pub seq: u64,
    pub shown: bool,
    req: Option<Req>,
    rect: (i32, i32, i32, i32),
    placed: Option<Place>,
    dragged: bool,
    ms: u32,
    anim: Option<Anim>,
    hide_at: Option<Instant>,
    test: bool,
    fade_window: bool,
    /// Whole-window zoom (1.0 = 100%): page CSS pixels are this much bigger.
    pub zoom: f64,
}

/// What the main page has to hear after the host acted.
pub enum Note {
    Closed(String, u64),
}

impl Pop {
    pub fn new(window: Window, view: wry::WebView, test: bool, dark: bool) -> Pop {
        let hwnd = hwnd_of(&window);
        unsafe {
            // A plain pop-up: no caption, no sizing border.
            let st = (WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS).0 as isize;
            SetWindowLongPtrW(hwnd, GWL_STYLE, st);
            let _ = SetWindowPos(hwnd, HWND::default(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        }
        glass(hwnd, dark);
        let fade_window = std::env::var("ETCHER_POP_FADE").map(|v| v != "content").unwrap_or(true);
        Pop {
            window,
            view,
            ready: false,
            queued: None,
            kind: String::new(),
            seq: 0,
            shown: false,
            req: None,
            rect: (0, 0, 0, 0),
            placed: None,
            dragged: false,
            ms: 0,
            anim: None,
            hide_at: None,
            test,
            fade_window,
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

    /// Ctrl+Plus or Ctrl+Minus in the app: the pop-up page grows with the main
    /// one, its edge keeps the desktop's corner, and a menu left open closes.
    pub fn set_zoom(&mut self, z: f64) -> Option<Note> {
        if (z - self.zoom).abs() < 1e-6 {
            return None;
        }
        let ratio = z / self.zoom;
        self.zoom = z;
        let _ = self.view.zoom(z);
        if self.ready {
            let _ = self.view.evaluate_script(&edge_radius_js(z));
        }
        if transient(&self.kind) {
            return self.hide(false);
        }
        // Settings or a dialog stay open: tell the page how much room the
        // screen has at the new size and measure again.
        if let Some(r) = self.req.as_mut() {
            r.scale *= ratio;
            if self.shown && self.ready {
                let w = (((r.work.right - r.work.left) as f64 / r.scale).floor() - 16.0).max(200.0);
                let h = (((r.work.bottom - r.work.top) as f64 / r.scale).floor() - 16.0).max(200.0);
                let _ = self.view.evaluate_script(&format!("window.pvFit&&pvFit({w},{h})"));
            }
        }
        None
    }

    fn eval(&mut self, js: String) {
        if self.ready {
            let _ = self.view.evaluate_script(&js);
        } else {
            self.queued = Some(js);
        }
    }

    /// `{"t":"popup",kind,seq,anchor:{x,y,w,h},place,align,ms,payload,update}`
    /// from the main page. Anchor values are the main page's CSS pixels.
    pub fn open(&mut self, main: &Window, v: &Value) -> Option<Note> {
        let kind = v["kind"].as_str().unwrap_or("");
        if !KINDS.contains(&kind) {
            return None;
        }
        let seq = v["seq"].as_u64().unwrap_or(0);
        let update = v["update"].as_bool().unwrap_or(false) && self.kind == kind && self.seq == seq;
        let mut note = None;
        if !update {
            if !self.kind.is_empty() {
                note = Some(Note::Closed(std::mem::take(&mut self.kind), self.seq));
            }
            self.hide_now();
            let scale = main.scale_factor() * self.zoom;
            let ip = main.inner_position().map(|p| (p.x, p.y)).unwrap_or((0, 0));
            let isz = main.inner_size();
            let mainr = (ip.0, ip.1, isz.width as i32, isz.height as i32);
            let a = &v["anchor"];
            let px = |k: &str| (a[k].as_f64().unwrap_or(0.0) * scale).round() as i32;
            let place = match v["place"].as_str().unwrap_or("below") {
                "above" => Place::Above,
                "point" => Place::Point,
                "center" => Place::Center,
                _ => Place::Below,
            };
            let anchor = if place == Place::Center { mainr } else { (ip.0 + px("x"), ip.1 + px("y"), px("w"), px("h")) };
            let work = work_area(anchor.0 + anchor.2 / 2, anchor.1 + anchor.3 / 2);
            let mscale = main
                .available_monitors()
                .find(|m| {
                    let (p, s) = (m.position(), m.size());
                    let (cx, cy) = (anchor.0 + anchor.2 / 2, anchor.1 + anchor.3 / 2);
                    cx >= p.x && cx < p.x + s.width as i32 && cy >= p.y && cy < p.y + s.height as i32
                })
                .map(|m| m.scale_factor() * self.zoom)
                .unwrap_or(scale);
            self.req = Some(Req { anchor, main: mainr, work, scale: mscale, place, right: v["align"].as_str() == Some("right") });
            self.kind = kind.to_string();
            self.seq = seq;
            self.dragged = false;
            self.placed = None;
            self.ms = if animations_on() { v["ms"].as_u64().unwrap_or(0).min(600) as u32 } else { 0 };
            // Lay the page out with the whole work area to grow into; the
            // window shrinks to what the surface measures before it shows.
            let (ww, wh) = (work.right - work.left, work.bottom - work.top);
            self.set_rect(work.left, work.top, ww, wh);
        }
        let payload = serde_json::to_string(&v["payload"]).unwrap_or_else(|_| "null".into());
        self.eval(format!("window.etcherPopupRender&&etcherPopupRender('{kind}',{payload},{seq})"));
        note
    }

    /// `{"t":"popup-size",w,h,seq}` from the pop-up page, in its CSS pixels.
    pub fn sized(&mut self, v: &Value) {
        if v["seq"].as_u64().unwrap_or(0) != self.seq || self.kind.is_empty() {
            return;
        }
        let Some(r) = self.req.as_ref() else { return };
        let (ww, wh) = (r.work.right - r.work.left, r.work.bottom - r.work.top);
        let w = ((v["w"].as_f64().unwrap_or(200.0) * r.scale).ceil() as i32).clamp(16, ww);
        let h = ((v["h"].as_f64().unwrap_or(100.0) * r.scale).ceil() as i32).clamp(16, wh);
        let gap = (4.0 * r.scale).round() as i32;
        let (a, wk) = (r.anchor, r.work);
        let mut place = r.place;
        let (mut x, mut y);
        match r.place {
            Place::Below | Place::Above => {
                x = if r.right { a.0 + a.2 - w } else { a.0 };
                let below = a.1 + a.3 + gap;
                let above = a.1 - gap - h;
                let room_below = below + h <= wk.bottom;
                let room_above = above >= wk.top;
                y = if r.place == Place::Below {
                    if room_below || !room_above { below } else { place = Place::Above; above }
                } else if room_above || !room_below {
                    above
                } else {
                    place = Place::Below;
                    below
                };
            }
            Place::Point => {
                x = if a.0 + w <= wk.right { a.0 } else { a.0 - w };
                y = if a.1 + h <= wk.bottom { a.1 } else { place = Place::Above; a.1 - h };
            }
            Place::Center => {
                x = r.main.0 + (r.main.2 - w) / 2;
                y = r.main.1 + (r.main.3 - h) / 2;
            }
        }
        if self.shown && self.dragged {
            x = self.rect.0;
            y = self.rect.1;
        }
        x = x.clamp(wk.left, (wk.right - w).max(wk.left));
        y = y.clamp(wk.top, (wk.bottom - h).max(wk.top));
        if self.shown && self.anim.is_none() {
            self.set_rect(x, y, w, h);
            return;
        }
        if self.shown {
            // Still opening: aim the slide at the new spot.
            self.set_size(w, h);
            if let Some(an) = self.anim.as_mut() {
                let d = (an.to.0 - an.from.0, an.to.1 - an.from.1);
                an.to = (x, y);
                an.from = (x - d.0, y - d.1);
            }
            self.rect = (x, y, w, h);
            return;
        }
        self.placed = Some(place);
        let slide = ((8.0 * r.scale).round() as i32).max(1);
        let dy = match place {
            Place::Below | Place::Point => -slide,
            Place::Above => slide,
            Place::Center => slide,
        };
        self.show_at(x, y, w, h, dy);
    }

    fn show_at(&mut self, x: i32, y: i32, w: i32, h: i32, dy: i32) {
        let hwnd = hwnd_of(&self.window);
        let ms = self.ms * 4 / 5;
        self.rect = (x, y, w, h);
        unsafe {
            if ms > 0 && self.fade_window {
                set_layered(hwnd, true);
                let _ = SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 0, LWA_ALPHA);
                self.set_rect(x, y + dy, w, h);
            } else {
                self.set_rect(x, y, w, h);
            }
            if ms > 0 && !self.fade_window {
                let _ = self.view.evaluate_script(&format!("window.etcherPopupAnim&&etcherPopupAnim(true,{ms},{dy})"));
            }
            let _ = ShowWindow(hwnd, if self.test { SW_SHOWNOACTIVATE } else { SW_SHOW });
            if !self.test {
                let _ = SetForegroundWindow(hwnd);
                let _ = self.view.focus();
            }
        }
        self.shown = true;
        self.hide_at = None;
        if ms > 0 && self.fade_window {
            self.anim = Some(Anim { start: Instant::now(), ms, opening: true, from: (x, y + dy), to: (x, y) });
        }
    }

    /// Close what is open. Returns the kind and turn so the page can be told.
    pub fn hide(&mut self, animate: bool) -> Option<Note> {
        if self.kind.is_empty() && !self.shown {
            return None;
        }
        let note = (!self.kind.is_empty()).then(|| Note::Closed(std::mem::take(&mut self.kind), self.seq));
        self.hide_at = None;
        // Hand the keyboard back to the main window at once, so a menu pick
        // that copies or pastes runs in a focused page.
        if !self.test {
            let hwnd = hwnd_of(&self.window);
            unsafe {
                if GetForegroundWindow() == hwnd {
                    if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
                        let _ = SetForegroundWindow(owner);
                    }
                }
            }
        }
        let ms = self.ms * 3 / 5;
        if animate && self.shown && ms > 0 {
            let hwnd = hwnd_of(&self.window);
            let (x, y) = (self.rect.0, self.rect.1);
            let slide = self.req.as_ref().map(|r| ((6.0 * r.scale).round() as i32).max(1)).unwrap_or(6);
            let dy = match self.placed {
                Some(Place::Above) => slide,
                Some(Place::Center) => slide,
                _ => -slide,
            };
            if self.fade_window {
                set_layered(hwnd, true);
                unsafe {
                    let _ = SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA);
                }
            } else {
                let _ = self.view.evaluate_script(&format!("window.etcherPopupAnim&&etcherPopupAnim(false,{ms},{dy})"));
            }
            self.anim = Some(Anim { start: Instant::now(), ms, opening: false, from: (x, y), to: (x, if self.fade_window { y + dy } else { y }) });
            self.shown = false;
        } else {
            self.hide_now();
        }
        note
    }

    fn hide_now(&mut self) {
        let hwnd = hwnd_of(&self.window);
        self.anim = None;
        self.hide_at = None;
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        set_layered(hwnd, false);
        // Also after a fade-out, which has already let go of the kind: the
        // hidden page must stop showing and polling what it had open.
        let _ = self.view.evaluate_script("window.etcherPopupReset&&etcherPopupReset()");
        self.shown = false;
    }

    /// One animation frame, and any focus-loss close that is due. True while
    /// the loop should keep waking quickly.
    pub fn step(&mut self) -> (bool, Option<Note>) {
        let mut note = None;
        if let Some(t) = self.hide_at {
            if Instant::now() >= t {
                self.hide_at = None;
                note = self.hide(true);
            }
        }
        let Some(an) = self.anim.as_ref() else { return (self.hide_at.is_some(), note) };
        let hwnd = hwnd_of(&self.window);
        let t = (an.start.elapsed().as_secs_f64() * 1000.0 / an.ms.max(1) as f64).min(1.0);
        let e = if an.opening { 1.0 - (1.0 - t).powi(3) } else { t * t };
        let x = an.from.0 + ((an.to.0 - an.from.0) as f64 * e).round() as i32;
        let y = an.from.1 + ((an.to.1 - an.from.1) as f64 * e).round() as i32;
        let alpha = if an.opening { e } else { 1.0 - e };
        let (opening, done) = (an.opening, t >= 1.0);
        if self.fade_window {
            unsafe {
                let _ = SetWindowPos(hwnd, HWND::default(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                let _ = SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), (alpha * 255.0).round() as u8, LWA_ALPHA);
            }
        }
        if done {
            self.anim = None;
            if opening {
                set_layered(hwnd, false);
            } else {
                self.hide_now();
            }
        }
        (self.anim.is_some() || self.hide_at.is_some(), note)
    }

    pub fn focus_changed(&mut self, focused: bool) {
        if focused {
            self.hide_at = None;
        } else if self.shown && transient(&self.kind) {
            self.hide_at = Some(Instant::now() + Duration::from_millis(100));
        }
    }

    /// The main window moved or changed size: anything hanging off it closes.
    pub fn main_moved(&mut self) -> Option<Note> {
        if transient(&self.kind) {
            self.hide(false)
        } else {
            None
        }
    }

    pub fn moved(&mut self, x: i32, y: i32) {
        if self.shown && self.anim.is_none() && (x, y) != (self.rect.0, self.rect.1) {
            self.dragged = true;
            self.rect.0 = x;
            self.rect.1 = y;
        }
    }

    pub fn drag(&mut self) {
        if self.shown && matches!(self.kind.as_str(), "prefs" | "dialog") {
            let _ = self.window.drag_window();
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

    fn fit_view(&self, w: i32, h: i32) {
        let _ = self.view.set_bounds(wry::Rect {
            position: wry::dpi::PhysicalPosition::new(0, 0).into(),
            size: wry::dpi::PhysicalSize::new(w.max(1) as u32, h.max(1) as u32).into(),
        });
    }
}

/// The page's edge radius in its own CSS pixels at zoom `z`, so it still
/// lands on the desktop's rounding.
pub fn edge_radius_js(z: f64) -> String {
    let r = corner_radius() as f64 / z.max(0.1);
    format!("(()=>{{for(const id of ['popEdge','bubEdge']){{const e=document.getElementById(id);if(e)e.style.setProperty('--np-r','{r:.3}px')}}}})()")
}

pub fn hwnd_of(w: &Window) -> HWND {
    HWND(w.hwnd() as *mut c_void)
}

pub fn set_layered(hwnd: HWND, on: bool) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let want = if on { ex | WS_EX_LAYERED.0 as isize } else { ex & !(WS_EX_LAYERED.0 as isize) };
        if want != ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want);
        }
    }
}

fn dwm_set<T>(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, v: &T) {
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, attr, v as *const T as *const c_void, std::mem::size_of::<T>() as u32);
    }
}

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    color: u32,
    anim: u32,
}

#[repr(C)]
struct CompositionData {
    attrib: u32,
    data: *mut c_void,
    size: usize,
}

/// Real acrylic behind the whole pop-up: the blur-behind accent that menus
/// and flyouts use, a Mocha (or Latte) tint, rounded by the desktop with no
/// system edge (the page draws its own).
pub fn glass(hwnd: HWND, dark: bool) {
    dwm_set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &(dark as i32));
    dwm_set(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND);
    dwm_set(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &1i32);
    dwm_set(hwnd, DWMWA_BORDER_COLOR, &0xFFFF_FFFEu32);
    no_caption(hwnd);
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("user32.dll")) else { return };
        let Some(f) = GetProcAddress(lib, s!("SetWindowCompositionAttribute")) else { return };
        let set: unsafe extern "system" fn(HWND, *mut CompositionData) -> BOOL = std::mem::transmute(f);
        // 0xAABBGGRR: Mocha base #1e1e2e or Latte base #eff1f5 at 60%. At 85%
        // and at 72% the glass check read the icon picker as barely frosted.
        let color = if dark { 0x992E_1E1E } else { 0x99F5_F1EF };
        let mut ap = AccentPolicy { state: 4, flags: 2, color, anim: 0 };
        let mut d = CompositionData { attrib: 19, data: &mut ap as *mut _ as *mut c_void, size: std::mem::size_of::<AccentPolicy>() };
        let _ = set(hwnd, &mut d);
    }
}

/// Sets the blur-behind accent on any window: state 0 turns it off, 4 is the
/// dark frosted glass. `color` is 0xAABBGGRR, the tint drawn over the blur.
pub fn accent(hwnd: HWND, state: u32, color: u32) {
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("user32.dll")) else { return };
        let Some(f) = GetProcAddress(lib, s!("SetWindowCompositionAttribute")) else { return };
        let set: unsafe extern "system" fn(HWND, *mut CompositionData) -> BOOL = std::mem::transmute(f);
        let mut ap = AccentPolicy { state, flags: if state == 0 { 0 } else { 2 }, color, anim: 0 };
        let mut d = CompositionData { attrib: 19, data: &mut ap as *mut _ as *mut c_void, size: std::mem::size_of::<AccentPolicy>() };
        let _ = set(hwnd, &mut d);
    }
}

pub fn work_area(x: i32, y: i32) -> RECT {
    unsafe {
        let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT { left: 0, top: 0, right: 1920, bottom: 1040 }
        }
    }
}

/// Windows' own "Animation effects" switch.
pub fn animations_on() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut BOOL as *mut c_void), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    on.as_bool()
}

/// The window corner radius the desktop draws, in CSS pixels: the corner
/// mod's setting while it is on, else Windows' own 8.
pub fn corner_radius() -> u32 {
    let read = |path: PCWSTR, name: PCWSTR| -> Option<u32> {
        let mut v = 0u32;
        let mut n = 4u32;
        let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, path, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut c_void), Some(&mut n)) };
        r.is_ok().then_some(v)
    };
    let off = read(w!("SOFTWARE\\Windhawk\\Engine\\Mods\\custom-corner-radius"), w!("Disabled"));
    match off {
        Some(0) => read(w!("SOFTWARE\\Windhawk\\Engine\\Mods\\custom-corner-radius\\Settings"), w!("radius"))
            .filter(|r| *r > 0 && *r <= 40)
            .unwrap_or(8),
        _ => 8,
    }
}

/// The Windows file picker, run on its own thread with the main window as
/// owner. `ext` may list several, "wav,mp3". `dir`, when it names a folder
/// that exists, is where the picker starts. With `folder` set it picks a
/// folder instead of a file (no file name, no type list). None when cancelled.
pub fn file_dialog(owner: isize, save: bool, folder: bool, title: &str, name: &str, ext: &str, dir: &str) -> Option<String> {
    let save = save && !folder;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let out = (|| -> windows::core::Result<String> {
            let dlg: IFileDialog = if save {
                CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?.cast()?
            } else {
                CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?.cast()?
            };
            if !title.is_empty() {
                dlg.SetTitle(&HSTRING::from(title))?;
            }
            if !name.is_empty() && !folder {
                dlg.SetFileName(&HSTRING::from(name))?;
            }
            if !dir.is_empty() && std::path::Path::new(dir).is_dir() {
                if let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(dir), None::<&windows::Win32::System::Com::IBindCtx>) {
                    let _ = dlg.SetFolder(&folder);
                }
            }
            let ext = if folder { "" } else { ext };
            let exts: Vec<String> = ext
                .split(|c| c == ',' || c == ';' || c == ' ')
                .map(|e| e.trim().trim_start_matches("*.").trim_start_matches('.').to_string())
                .filter(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()))
                .collect();
            // The filter strings must outlive the call that reads them.
            let label = HSTRING::from(format!("{} files", exts.iter().map(|e| e.to_uppercase()).collect::<Vec<_>>().join(", ")));
            let spec = HSTRING::from(exts.iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join(";"));
            let all_label = HSTRING::from("All files");
            let all_spec = HSTRING::from("*.*");
            if !exts.is_empty() {
                dlg.SetDefaultExtension(&HSTRING::from(exts[0].as_str()))?;
                let specs = [
                    COMDLG_FILTERSPEC { pszName: PCWSTR(label.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) },
                    COMDLG_FILTERSPEC { pszName: PCWSTR(all_label.as_ptr()), pszSpec: PCWSTR(all_spec.as_ptr()) },
                ];
                dlg.SetFileTypes(&specs)?;
            }
            let o = dlg.GetOptions()?;
            let mode = if folder {
                FOS_PICKFOLDERS | FOS_PATHMUSTEXIST
            } else if save {
                FOS_OVERWRITEPROMPT
            } else {
                FOS_FILEMUSTEXIST
            };
            dlg.SetOptions(o | FOS_FORCEFILESYSTEM | mode)?;
            dlg.Show(HWND(owner as *mut c_void))?;
            let item = dlg.GetResult()?;
            let p = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const c_void));
            Ok(s)
        })();
        CoUninitialize();
        out.ok().filter(|s| !s.is_empty())
    }
}

/// Windows still paints its old light caption (the light blue strip with
/// "Etcher pop-up" in it) across the top of a frameless window when it gains
/// or loses focus, or when the theme draws its caption parts. Settings and
/// dialogs take focus, so they showed it. Answer those messages without
/// letting Windows paint anything.
pub fn no_caption(hwnd: HWND) {
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(no_caption_proc), 0xE7C4, 0);
    }
}

unsafe extern "system" fn no_caption_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    const WM_NCPAINT: u32 = 0x0085;
    const WM_NCACTIVATE: u32 = 0x0086;
    const WM_NCUAHDRAWCAPTION: u32 = 0x00AE;
    const WM_NCUAHDRAWFRAME: u32 = 0x00AF;
    match msg {
        // -1: keep the focus change, skip the caption repaint.
        WM_NCACTIVATE => DefSubclassProc(hwnd, msg, wp, LPARAM(-1)),
        WM_NCPAINT | WM_NCUAHDRAWCAPTION | WM_NCUAHDRAWFRAME => LRESULT(0),
        _ => DefSubclassProc(hwnd, msg, wp, lp),
    }
}
