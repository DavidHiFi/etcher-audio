//! A VST2 plugin's own window. It lives on the plugin thread in a plain Win32
//! window sized to what the plugin asks for. The plugin is given a timer tick
//! (`effEditIdle`) about every 30 ms while the window is open. Closing the
//! window saves nothing by itself: `on_close` runs with the plugin still alive,
//! and the caller stores the plugin's settings there.

#![allow(non_snake_case)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::abi::*;
use super::host::Instance;
use crate::vst3::editor::{app_icon, outer_for};

pub type OnClose = Box<dyn FnOnce(&Arc<Instance>) + Send>;

struct Open {
    inst: Arc<Instance>,
    on_close: Option<OnClose>,
}

thread_local! {
    static OPEN: RefCell<HashMap<isize, Open>> = RefCell::new(HashMap::new());
}

const CLASS: PCWSTR = windows::core::w!("EtcherVst2Window");
const IDLE_TIMER: usize = 1;
const IDLE_MS: u32 = 30;
/// The most a plugin may ask for, per side: an absurd size is clamped, not
/// handed to the window manager.
pub const MAX_EDITOR_DIM: i32 = 4096;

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

/// The plugin's wanted client size, if it says.
fn wanted_size(inst: &Instance) -> Option<(i32, i32)> {
    let mut r: *mut ERect = std::ptr::null_mut();
    inst.dispatch(effEditGetRect, 0, 0, &mut r as *mut *mut ERect as *mut c_void, 0.0);
    if r.is_null() {
        return None;
    }
    let r = unsafe { *r };
    let (w, h) = ((r.right as i32 - r.left as i32), (r.bottom as i32 - r.top as i32));
    (w > 0 && h > 0).then_some((w.min(MAX_EDITOR_DIM), h.min(MAX_EDITOR_DIM)))
}

/// Point an already-open window at the newest close callback, so a repeat
/// open does not silently drop the caller's save-on-close.
fn replace_on_close(inst: &Arc<Instance>, on_close: OnClose) {
    OPEN.with(|m| {
        for o in m.borrow_mut().values_mut() {
            if Arc::ptr_eq(&o.inst, inst) {
                o.on_close = Some(on_close);
                return;
            }
        }
    });
}

fn raise(inst: &Arc<Instance>) -> bool {
    OPEN.with(|m| {
        for (h, o) in m.borrow().iter() {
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

/// Open the plugin's own window. Must run on the plugin thread.
pub fn open(inst: Arc<Instance>, title: &str, show: bool, on_close: OnClose) -> Result<isize, String> {
    if show && raise(&inst) {
        replace_on_close(&inst, on_close);
        return Ok(0);
    }
    if !inst.has_editor() {
        return Err(format!("{} has no window of its own", inst.name));
    }
    unsafe {
        let (w, h) = wanted_size(&inst).unwrap_or((600, 400));
        let style = WS_OVERLAPPEDWINDOW & !(WS_THICKFRAME | WS_MAXIMIZEBOX);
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
        inst.host().editor.store(hwnd.0 as isize, Ordering::Relaxed);
        inst.window.store(true, Ordering::Relaxed);
        OPEN.with(|m| m.borrow_mut().insert(hwnd.0 as isize, Open { inst: Arc::clone(&inst), on_close: Some(on_close) }));
        // Some plugins return 0 although they drew, so the answer is not checked.
        inst.dispatch(effEditOpen, 0, 0, hwnd.0, 0.0);
        // Many plugins only know their real size once the window is open.
        if let Some((w, h)) = wanted_size(&inst) {
            resize_to(hwnd.0 as isize, w, h);
        }
        let _ = SetTimer(hwnd, IDLE_TIMER, IDLE_MS, None);
        if show {
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(hwnd.0 as isize)
    }
}

/// Give the window a client area of `w` x `h` (the plugin asked for it,
/// clamped to a sane size per side).
pub fn resize_to(hwnd: isize, w: i32, h: i32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let (w, h) = (w.min(MAX_EDITOR_DIM), h.min(MAX_EDITOR_DIM));
    unsafe {
        let hwnd = HWND(hwnd as *mut _);
        let s = WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32);
        let ex = WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
        let (ow, oh) = outer_for(s, ex, w, h);
        let _ = SetWindowPos(hwnd, None, 0, 0, ow, oh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
    }
}

/// Close this plugin's window if it has one, as if its X was clicked.
/// Plugin thread only. Used when a step is removed so a window cannot
/// outlive the step it belongs to.
pub fn close_instance(inst: &Arc<Instance>) {
    let hwnd = OPEN.with(|m| m.borrow().iter().find(|(_, o)| Arc::ptr_eq(&o.inst, inst)).map(|(h, _)| *h));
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

pub fn open_count() -> usize {
    OPEN.with(|m| m.borrow().len())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let key = hwnd.0 as isize;
    match msg {
        WM_TIMER if wp.0 == IDLE_TIMER => {
            let inst = OPEN.with(|m| m.borrow().get(&key).map(|o| Arc::clone(&o.inst)));
            if let Some(i) = inst {
                i.dispatch(effEditIdle, 0, 0, std::ptr::null_mut(), 0.0);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, IDLE_TIMER);
            // Take it out of the map first: the plugin may pump messages while closing.
            let open = OPEN.with(|m| m.borrow_mut().remove(&key));
            if let Some(mut o) = open {
                o.inst.window.store(false, Ordering::Relaxed);
                o.inst.host().editor.store(0, Ordering::Relaxed);
                o.inst.dispatch(effEditClose, 0, 0, std::ptr::null_mut(), 0.0);
                if let Some(f) = o.on_close.take() {
                    f(&o.inst);
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
