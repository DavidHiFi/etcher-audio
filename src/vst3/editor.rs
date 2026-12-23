//! A plugin's own window. It lives on the plugin thread, inside a plain Win32
//! window that follows the plugin's size requests and lets you drag its edges
//! when the plugin allows it. Closing the window leaves the plugin running.

#![allow(non_snake_case)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::Arc;

use vst3::Steinberg::Vst::IEditControllerTrait;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComWrapper};
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::plugin::Instance;

pub type OnClose = Box<dyn FnOnce(&Arc<Instance>) + Send>;

struct Open {
    inst: Arc<Instance>,
    view: ComPtr<IPlugView>,
    frame: ComWrapper<Frame>,
    resizable: bool,
    on_close: Option<OnClose>,
}

thread_local! {
    static OPEN: RefCell<HashMap<isize, Open>> = RefCell::new(HashMap::new());
}

/// Largest view a plugin may ask for, in either direction. A plugin asking
/// for more than this (or a negative size) is clamped instead of being
/// handed a window the desktop cannot place.
const MAX_VIEW: i32 = 16_384;

/// Clamp a requested view size to something a window can actually be.
pub fn clamp_view_size(w: i32, h: i32) -> (i32, i32) {
    (w.clamp(1, MAX_VIEW), h.clamp(1, MAX_VIEW))
}

/// What the plugin calls when it wants its window to change size.
struct Frame {
    hwnd: AtomicIsize,
    /// The view this frame belongs to, as a raw pointer. A resize request
    /// from any other view (a stale one, say) is refused.
    view: AtomicIsize,
    /// Depth of resizes we are performing for the plugin, so WM_SIZE does
    /// not call back into the plugin in the middle of its own request.
    /// A counter, not a flag: a nested request cannot clear the outer
    /// one's guard early and leave it stuck set afterwards.
    busy: AtomicU32,
}

struct BusyGuard<'a>(&'a Frame);
impl<'a> BusyGuard<'a> {
    fn new(f: &'a Frame) -> Self {
        f.busy.fetch_add(1, Ordering::AcqRel);
        Self(f)
    }
}
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Class for Frame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for Frame {
    unsafe fn resizeView(&self, view: *mut IPlugView, newSize: *mut ViewRect) -> tresult {
        if view.is_null() || newSize.is_null() {
            return kInvalidArgument;
        }
        // Only the view this frame was made for may resize the window.
        let want = self.view.load(Ordering::Relaxed);
        if want != 0 && want != view as isize {
            return kResultFalse;
        }
        let hwnd = HWND(self.hwnd.load(Ordering::Relaxed) as *mut _);
        if hwnd.0.is_null() {
            return kResultFalse;
        }
        let r = *newSize;
        let (cw, ch) = clamp_view_size(r.right - r.left, r.bottom - r.top);
        let (w, h) = outer_size(hwnd, cw, ch);
        let _guard = BusyGuard::new(self);
        let _ = SetWindowPos(hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let mut vr = ViewRect { left: 0, top: 0, right: client.right, bottom: client.bottom };
        if let Some(v) = vst3::ComRef::<IPlugView>::from_raw(view) {
            v.onSize(&mut vr);
        }
        kResultOk
    }
}

unsafe fn styles(hwnd: HWND) -> (WINDOW_STYLE, WINDOW_EX_STYLE) {
    (WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32), WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32))
}

/// Window size that gives a client area of `w` x `h`.
unsafe fn outer_size(hwnd: HWND, w: i32, h: i32) -> (i32, i32) {
    let (s, ex) = styles(hwnd);
    outer_for(s, ex, w, h)
}

pub(crate) unsafe fn outer_for(s: WINDOW_STYLE, ex: WINDOW_EX_STYLE, w: i32, h: i32) -> (i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: w, bottom: h };
    let _ = AdjustWindowRectEx(&mut r, s, false, ex);
    (r.right - r.left, r.bottom - r.top)
}

const CLASS: PCWSTR = windows::core::w!("EtcherPluginWindow");

unsafe fn register() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::AcqRel) {
        return;
    }
    let inst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: inst.into(),
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        hIcon: app_icon(inst.into(), SM_CXICON),
        hIconSm: app_icon(inst.into(), SM_CXSMICON),
        lpszClassName: CLASS,
        ..Default::default()
    };
    RegisterClassExW(&wc);
}

/// Etcher's own icon (resource 1 in the exe) at the size Windows wants for
/// `metric`, so a plugin's window shows it in its title bar and the taskbar
/// instead of the blank stock one.
pub(crate) unsafe fn app_icon(inst: HINSTANCE, metric: SYSTEM_METRICS_INDEX) -> HICON {
    let n = GetSystemMetrics(metric);
    LoadImageW(inst, PCWSTR(1 as *const u16), IMAGE_ICON, n, n, LR_DEFAULTCOLOR)
        .map(|h| HICON(h.0))
        .unwrap_or_default()
}

/// Is this plugin's window already open? Brings it to the front if so.
fn raise(inst: &Arc<Instance>) -> bool {
    OPEN.with(|m| {
        let m = m.borrow();
        for (h, o) in m.iter() {
            if Arc::ptr_eq(&o.inst, inst) {
                unsafe {
                    let hwnd = HWND(*h as *mut _);
                    let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
                    let _ = SetForegroundWindow(hwnd);
                }
                return true;
            }
        }
        false
    })
}

/// Open the plugin's own window. Must run on the plugin thread. `on_close`
/// runs there when the window is closed, with the plugin still alive.
pub fn open(inst: Arc<Instance>, title: &str, show: bool, on_close: OnClose) -> Result<isize, String> {
    if show && raise(&inst) {
        return Ok(0);
    }
    let Some(ctrl) = inst.controller.clone() else {
        return Err(format!("{} has no window of its own", inst.name));
    };
    unsafe {
        let raw = ctrl.createView(b"editor\0".as_ptr() as FIDString);
        let view = ComPtr::<IPlugView>::from_raw(raw).ok_or_else(|| format!("{} has no window of its own", inst.name))?;
        if view.isPlatformTypeSupported(kPlatformTypeHWND) != kResultOk {
            return Err(format!("{}'s window does not work on Windows", inst.name));
        }
        let mut size = ViewRect { left: 0, top: 0, right: 600, bottom: 400 };
        view.getSize(&mut size);
        let (w, h) = ((size.right - size.left).max(50), (size.bottom - size.top).max(50));
        let resizable = view.canResize() == kResultOk;
        let style = if resizable { WS_OVERLAPPEDWINDOW } else { WS_OVERLAPPEDWINDOW & !(WS_THICKFRAME | WS_MAXIMIZEBOX) };
        let ex = WINDOW_EX_STYLE::default();
        let (ow, oh) = outer_for(style, ex, w, h);
        register();
        let wtitle: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        let hwnd = CreateWindowExW(
            ex,
            CLASS,
            PCWSTR(wtitle.as_ptr()),
            style | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            ow,
            oh,
            None,
            None,
            GetModuleHandleW(None).unwrap_or_default(),
            None,
        )
        .map_err(|e| format!("cannot make a window: {e}"))?;
        let frame = ComWrapper::new(Frame { hwnd: AtomicIsize::new(hwnd.0 as isize), view: AtomicIsize::new(view.as_ptr() as isize), busy: AtomicU32::new(0) });
        if let Some(f) = frame.as_com_ref::<IPlugFrame>() {
            view.setFrame(f.as_ptr());
        }
        if view.attached(hwnd.0, kPlatformTypeHWND) != kResultOk {
            view.setFrame(std::ptr::null_mut());
            let _ = DestroyWindow(hwnd);
            return Err(format!("{} would not draw its window", inst.name));
        }
        inst.window.store(true, Ordering::Relaxed);
        OPEN.with(|m| m.borrow_mut().insert(hwnd.0 as isize, Open { inst, view, frame, resizable, on_close: Some(on_close) }));
        if show {
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(hwnd.0 as isize)
    }
}

/// The plugin window's client size, for checks.
pub fn client_size(hwnd: isize) -> (i32, i32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(HWND(hwnd as *mut _), &mut r);
    }
    (r.right, r.bottom)
}

/// Close this plugin's window if it has one, as if its X was clicked.
/// Plugin thread only. Used when a step is removed so a window cannot
/// outlive the instance it draws through.
pub fn close_instance(inst: &Arc<Instance>) {
    let hwnd = OPEN.with(|m| {
        let m = m.borrow();
        m.iter().find(|(_, o)| Arc::ptr_eq(&o.inst, inst)).map(|(h, _)| *h)
    });
    if let Some(h) = hwnd {
        close(h);
    }
}

/// Close one window as if its X was clicked. Plugin thread only.
pub fn close(hwnd: isize) {
    unsafe {
        let _ = DestroyWindow(HWND(hwnd as *mut _));
    }
}

/// How many plugin windows are open. Plugin thread only.
pub fn open_count() -> usize {
    OPEN.with(|m| m.borrow().len())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let key = hwnd.0 as isize;
    match msg {
        WM_SIZING => {
            // Let the plugin round the size it is being dragged to.
            let r = &mut *(lp.0 as *mut RECT);
            let fix = OPEN.with(|m| {
                let m = m.borrow();
                let o = m.get(&key)?;
                if !o.resizable {
                    return None;
                }
                let (s, ex) = styles(hwnd);
                let (bw, bh) = outer_for(s, ex, 0, 0);
                let mut vr = ViewRect { left: 0, top: 0, right: (r.right - r.left - bw).max(1), bottom: (r.bottom - r.top - bh).max(1) };
                o.view.checkSizeConstraint(&mut vr);
                Some((vr.right - vr.left + bw, vr.bottom - vr.top + bh))
            });
            if let Some((w, h)) = fix {
                let edge = wp.0 as u32;
                if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
                    r.left = r.right - w;
                } else {
                    r.right = r.left + w;
                }
                if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
                    r.top = r.bottom - h;
                } else {
                    r.bottom = r.top + h;
                }
            }
            LRESULT(1)
        }
        WM_SIZE => {
            OPEN.with(|m| {
                let m = m.borrow();
                if let Some(o) = m.get(&key) {
                    if o.resizable && o.frame.busy.load(Ordering::Relaxed) == 0 && wp.0 as u32 != SIZE_MINIMIZED {
                        let mut vr = ViewRect { left: 0, top: 0, right: (lp.0 & 0xFFFF) as i32, bottom: ((lp.0 >> 16) & 0xFFFF) as i32 };
                        o.view.onSize(&mut vr);
                    }
                }
            });
            LRESULT(0)
        }
        WM_ACTIVATE => {
            OPEN.with(|m| {
                if let Some(o) = m.borrow().get(&key) {
                    o.view.onFocus((wp.0 & 0xFFFF != 0) as TBool);
                }
            });
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_SETFOCUS => {
            OPEN.with(|m| {
                if let Some(o) = m.borrow().get(&key) {
                    o.view.onFocus(1 as TBool);
                }
            });
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            OPEN.with(|m| {
                if let Some(o) = m.borrow().get(&key) {
                    o.view.onFocus(0 as TBool);
                }
            });
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // Windows suggests the new window rectangle in lParam; take it
            // so the plugin window lands at the right size on the new
            // display instead of being clipped or left tiny.
            if lp.0 != 0 {
                let r = unsafe { *(lp.0 as *const RECT) };
                let (w, h) = ((r.right - r.left).max(1), (r.bottom - r.top).max(1));
                let _ = SetWindowPos(hwnd, None, r.left, r.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            // Take it out of the map first: the plugin may pump messages in removed().
            let open = OPEN.with(|m| m.borrow_mut().remove(&key));
            if let Some(mut o) = open {
                o.inst.window.store(false, Ordering::Relaxed);
                o.frame.hwnd.store(0, Ordering::Relaxed);
                o.view.removed();
                o.view.setFrame(std::ptr::null_mut());
                drop(o.view);
                if let Some(f) = o.on_close.take() {
                    f(&o.inst);
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_sizes_are_clamped_to_a_placeable_window() {
        assert_eq!(clamp_view_size(600, 400), (600, 400));
        assert_eq!(clamp_view_size(0, -5), (1, 1));
        assert_eq!(clamp_view_size(100_000, 20_000), (MAX_VIEW, MAX_VIEW));
    }

    #[test]
    fn a_nested_resize_cannot_clear_the_outer_guard() {
        let f = Frame { hwnd: AtomicIsize::new(0), view: AtomicIsize::new(0), busy: AtomicU32::new(0) };
        {
            let _outer = BusyGuard::new(&f);
            {
                let _inner = BusyGuard::new(&f);
            }
            // The inner guard is gone; the outer one still holds.
            assert_eq!(f.busy.load(Ordering::Relaxed), 1);
        }
        assert_eq!(f.busy.load(Ordering::Relaxed), 0);
    }
}
