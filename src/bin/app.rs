//! Etcher.exe: the desktop app. One window showing the Etcher page,
//! a tray icon, the glass material and the title bar the owner picks.

#![windows_subsystem = "windows"]

#[path = "app/popup.rs"]
mod popup;
#[path = "app/bubble.rs"]
mod bubble;

use etcher::serve::{self, App, WindowCmd, DEFAULT_UI_PORT};
use etcher::settings::{self, WindowRect};
use etcher::{applog, mixer, remote};
use serde_json::Value;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Icon, ResizeDirection, Window, WindowBuilder};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::core::{w, PCSTR};
use windows::Win32::Foundation::{GetLastError, BOOL, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmEnableBlurBehindWindow, DwmExtendFrameIntoClientArea, DwmFlush, DwmSetWindowAttribute,
    DWMWA_CAPTION_COLOR, DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWM_SYSTEMBACKDROP_TYPE, DWMWINDOWATTRIBUTE,
};
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, FillRect, GetStockObject, BLACK_BRUSH, HBRUSH, HDC, HGDIOBJ, HRGN, InvalidateRect,
    RedrawWindow, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowLongPtrW, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
    GWL_STYLE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WDA_EXCLUDEFROMCAPTURE,
    WDA_NONE, WS_CAPTION, WS_SYSMENU, WS_THICKFRAME, IsZoomed, NCCALCSIZE_PARAMS, STYLESTRUCT,
};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
};
use webview2_com::ProcessFailedEventHandler;
use wry::{PageLoadEvent, WebContext, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

/// How the page's browser engine starts. The first part is wry's own default,
/// which setting any argument replaces. Maglev, the middle stage of the script
/// compiler, crashes Etcher's page within seconds of opening on WebView2 159
/// (seen 2026-12-18), so it is off; the full compiler after it still runs.
const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --js-flags=--no-maglev";

/// A crashed page comes back by itself instead of leaving the engine's error
/// page in the window. Three times a minute at most, so a page that always
/// crashes cannot loop.
fn reload_after_crash(name: &'static str, view: &wry::WebView) {
    let recent = std::cell::RefCell::new(Vec::<Instant>::new());
    let handler = ProcessFailedEventHandler::create(Box::new(move |page, args| {
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        if let Some(a) = args.as_ref() {
            unsafe { a.ProcessFailedKind(&mut kind)? };
        }
        if kind != COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
            applog::warn("app", format!("the {name} page's browser engine had a problem (kind {})", kind.0));
            return Ok(());
        }
        if !may_reload(&mut recent.borrow_mut(), Instant::now()) {
            applog::error("app", format!("the {name} page keeps crashing, so it was left as it is. Sound is not affected."));
            return Ok(());
        }
        applog::warn("app", format!("the {name} page crashed and was loaded again. Sound is not affected."));
        match page.as_ref() {
            Some(p) => unsafe { p.Reload() },
            None => Ok(()),
        }
    }));
    let mut token = 0i64;
    if let Err(e) = unsafe { view.webview().add_ProcessFailed(&handler, &mut token) } {
        applog::warn("app", format!("the {name} page is not watched for crashes: {e}"));
    }
}

/// Whether a page that just crashed may load again: three times in any minute.
fn may_reload(recent: &mut Vec<Instant>, now: Instant) -> bool {
    recent.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
    if recent.len() >= 3 {
        return false;
    }
    recent.push(now);
    true
}

enum UserEvent {
    Window(WindowCmd),
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    Ipc(String),
    Loaded,
    /// A message from the pop-up window's page.
    PopIpc(String),
    PopLoaded,
    /// A message from a bubble's page (0 the tip, 1 the toasts).
    BubIpc(u8, String),
    BubLoaded(u8),
    /// A script to run in the main page (false) or the pop-up (true), such as
    /// a file picker's answer.
    Eval(bool, String),
}

/// ETCHER_UI_TEST=1 with ETCHER_UI_URL: a window onto another server's page
/// for checking the look. No audio engine, no devices, no tray, no saved
/// state, and no window ever takes focus.
fn test_mode() -> bool {
    std::env::var("ETCHER_UI_TEST").map(|v| v == "1").unwrap_or(false)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let hidden_arg = args.iter().any(|a| a == "--hidden");
    // --page mixer (or routing, settings...) opens on that page: handy for a
    // Stream Deck button.
    let page_arg = args
        .iter()
        .position(|a| a == "--page")
        .and_then(|i| args.get(i + 1))
        .filter(|p| serve::PAGES.contains(&p.as_str()))
        .cloned();

    let test = test_mode();
    // One copy only: a second launch just brings the first one forward.
    if !test {
        unsafe {
            let m = CreateMutexW(None, true, w!("Local\\Etcher.App"));
            if m.is_ok() && GetLastError() == ERROR_ALREADY_EXISTS {
                show_running_copy(page_arg.as_deref());
                return;
            }
            std::mem::forget(m);
        }
    }

    let (app, base, start): (Option<Arc<App>>, String, settings::Settings) = if test {
        let base = std::env::var("ETCHER_UI_URL").unwrap_or_else(|_| "http://127.0.0.1:8793".into());
        let base = base.trim_end_matches('/').to_string();
        let s = ureq::get(&format!("{base}/app/settings"))
            .set("X-Etcher", "1")
            .timeout(Duration::from_secs(5))
            .call()
            .ok()
            .and_then(|r| r.into_string().ok())
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| serde_json::from_value(v["settings"].clone()).ok())
            .unwrap_or_default();
        (None, base, s)
    } else {
        let app = App::new(true);
        let listener = match serve::bind(DEFAULT_UI_PORT) {
            Ok(l) => l,
            Err(e) => {
                applog::error("app", e);
                return;
            }
        };
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(DEFAULT_UI_PORT);
        let _ = std::fs::write(settings::port_path(), port.to_string());
        {
            let a = Arc::clone(&app);
            std::thread::Builder::new().name("server".into()).spawn(move || serve::listen(a, listener)).ok();
        }
        applog::info("app", format!("Etcher {} started", serve::VERSION));
        let start = app.settings.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if start.start_routing {
            if let Err(e) = app.start_routing() {
                applog::warn("routing", format!("routing didn't start on open: {e}"));
            }
        }
        (Some(app), format!("http://127.0.0.1:{port}"), start)
    };
    let start_hidden = hidden_arg || start.start_hidden;
    let dark0 = start.is_dark();
    set_menu_mode(dark0);

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    if let Some(app) = app.as_ref() {
        let p = Mutex::new(event_loop.create_proxy());
        app.set_window(Box::new(move |cmd| {
            if let Ok(p) = p.lock() {
                let _ = p.send_event(UserEvent::Window(cmd));
            }
        }));
        let p = Mutex::new(event_loop.create_proxy());
        TrayIconEvent::set_event_handler(Some(move |e| {
            if let Ok(p) = p.lock() {
                let _ = p.send_event(UserEvent::Tray(e));
            }
        }));
        let p = Mutex::new(event_loop.create_proxy());
        MenuEvent::set_event_handler(Some(move |e| {
            if let Ok(p) = p.lock() {
                let _ = p.send_event(UserEvent::Menu(e));
            }
        }));
    }

    let mut wb = WindowBuilder::new()
        .with_title("Etcher Audio Router")
        .with_inner_size(LogicalSize::new(1180.0, 760.0))
        .with_min_inner_size(LogicalSize::new(380.0, 520.0))
        // The Windows frame stays on in both title bar modes. Etcher's own bar
        // only pulls the page up over the caption (see frame_guard), so a switch
        // never tears the frame down and rebuilds it: that rebuild is what left
        // a frozen light old-style caption on screen.
        .with_decorations(true)
        .with_transparent(true)
        .with_visible(false)
        .with_window_icon(Icon::from_rgba(icon_rgba(64), 64, 64).ok());
    if let Some(r) = start.window.as_ref().filter(|_| !test) {
        let on_screen = event_loop.available_monitors().any(|m| {
            let (p, s) = (m.position(), m.size());
            let (x, y) = (r.x + 80, r.y + 16);
            x >= p.x && x < p.x + s.width as i32 && y >= p.y && y < p.y + s.height as i32
        });
        if on_screen && r.w >= 380 && r.h >= 400 {
            wb = wb
                .with_position(PhysicalPosition::new(r.x, r.y))
                .with_inner_size(PhysicalSize::new(r.w, r.h))
                .with_maximized(r.maximized);
        }
    }
    // A test copy opens where its test asks ("x,y,w,h" in screen pixels), so it
    // never flashes up on the owner's main screen first.
    if test {
        wb = wb.with_focused(false);
    }
    if let Some(v) = test.then(|| std::env::var("ETCHER_UI_TEST_RECT").ok()).flatten() {
        let n: Vec<i32> = v.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        if let [x, y, w, h] = n[..] {
            wb = wb.with_position(PhysicalPosition::new(x, y)).with_inner_size(PhysicalSize::new(w.max(380) as u32, h.max(520) as u32));
        }
    }
    let window = wb.build(&event_loop).expect("window");
    apply_capture(window.hwnd(), start.streamer_mode);
    CUSTOM_FRAME.store(start.titlebar == "custom", Ordering::Relaxed);
    unsafe {
        let _ = SetWindowSubclass(HWND(window.hwnd() as *mut c_void), Some(frame_guard), 0xE7C5, 0);
    }
    apply_look(&window, dark0, &start.material, 0x1e1e2e, start.tint);

    let data_dir = if test {
        std::env::temp_dir().join("etcher-ui-test").join("WebView2")
    } else {
        std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(settings::dir)
            .join("Etcher")
            .join("WebView2")
    };
    let mut ctx = WebContext::new(Some(data_dir));
    let ipc_proxy = event_loop.create_proxy();
    let load_proxy = event_loop.create_proxy();
    let nav_base = base.clone();
    let webview = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_url(format!("{base}/"))
        .with_transparent(true)
        .with_devtools(false)
        .with_default_context_menus(false)
        .with_hotkeys_zoom(false)
        .with_browser_accelerator_keys(false)
        .with_additional_browser_args(BROWSER_ARGS)
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::Ipc(req.into_body()));
        })
        .with_on_page_load_handler(move |ev, _| {
            if matches!(ev, PageLoadEvent::Finished) {
                let _ = load_proxy.send_event(UserEvent::Loaded);
            }
        })
        .with_navigation_handler(move |url| url.starts_with(&nav_base))
        .build(&window)
        .expect("webview");
    reload_after_crash("main", &webview);

    // The pop-up window: hidden, owned by the main window so it stays above
    // it and off the taskbar, loaded once and kept warm.
    let mut pop = {
        let pw = WindowBuilder::new()
            .with_title("Etcher pop-up")
            .with_decorations(false)
            // tao's default shadow keeps an 8px frame inside the window,
            // which crops the page on the right and bottom.
            .with_undecorated_shadow(false)
            .with_resizable(false)
            .with_transparent(true)
            .with_visible(false)
            .with_focused(false)
            .with_skip_taskbar(true)
            .with_owner_window(window.hwnd())
            .with_inner_size(PhysicalSize::new(400u32, 300u32))
            .build(&event_loop)
            .expect("pop-up window");
        apply_capture(pw.hwnd(), start.streamer_mode);
        let ipc = event_loop.create_proxy();
        let load = event_loop.create_proxy();
        let nav = base.clone();
        let view = WebViewBuilder::new_with_web_context(&mut ctx)
            .with_url(format!("{base}/?popup=1&r={}", popup::corner_radius()))
            .with_transparent(true)
            .with_devtools(false)
            .with_default_context_menus(false)
            .with_hotkeys_zoom(false)
            .with_browser_accelerator_keys(false)
            .with_additional_browser_args(BROWSER_ARGS)
            .with_ipc_handler(move |req| {
                let _ = ipc.send_event(UserEvent::PopIpc(req.into_body()));
            })
            .with_on_page_load_handler(move |ev, _| {
                if matches!(ev, PageLoadEvent::Finished) {
                    let _ = load.send_event(UserEvent::PopLoaded);
                }
            })
            .with_navigation_handler(move |url| url.starts_with(&nav))
            .build(&pw)
            .expect("pop-up page");
        reload_after_crash("pop-up", &view);
        popup::Pop::new(pw, view, test, dark0)
    };
    // The hover tip and the toast stack: two more warm hidden windows on
    // real glass, so neither is a see-through box drawn inside the page.
    // Whether the tip on show belongs to the pop-up (it goes when that closes).
    let mut tip_from_pop = false;
    let mut bubs: Vec<bubble::Bubble> = [bubble::Kind::Tip, bubble::Kind::Toast]
        .into_iter()
        .enumerate()
        .map(|(i, kind)| {
            let i = i as u8;
            let bw = WindowBuilder::new()
                .with_title(if i == 0 { "Etcher tip" } else { "Etcher notice" })
                .with_decorations(false)
                .with_undecorated_shadow(false)
                .with_resizable(false)
                .with_transparent(true)
                .with_visible(false)
                .with_focused(false)
                .with_skip_taskbar(true)
                .with_owner_window(window.hwnd())
                .with_inner_size(PhysicalSize::new(320u32, 80u32))
                .build(&event_loop)
                .expect("bubble window");
            apply_capture(bw.hwnd(), start.streamer_mode);
            let ipc = event_loop.create_proxy();
            let load = event_loop.create_proxy();
            let nav = base.clone();
            let view = WebViewBuilder::new_with_web_context(&mut ctx)
                .with_url(format!("{base}/?bubble=1&r={}", popup::corner_radius()))
                .with_transparent(true)
                .with_devtools(false)
                .with_default_context_menus(false)
                .with_hotkeys_zoom(false)
                .with_browser_accelerator_keys(false)
                .with_additional_browser_args(BROWSER_ARGS)
                .with_ipc_handler(move |req| {
                    let _ = ipc.send_event(UserEvent::BubIpc(i, req.into_body()));
                })
                .with_on_page_load_handler(move |ev, _| {
                    if matches!(ev, PageLoadEvent::Finished) {
                        let _ = load.send_event(UserEvent::BubLoaded(i));
                    }
                })
                .with_navigation_handler(move |url| url.starts_with(&nav))
                .build(&bw)
                .expect("bubble page");
            reload_after_crash(if i == 0 { "tip" } else { "notice" }, &view);
            bubble::Bubble::new(bw, view, kind, test, dark0)
        })
        .collect();
    // Whole-window zoom (Ctrl+Plus, Ctrl+Minus, Ctrl+0), kept in settings.
    let zoom0 = start.zoom as f64 / 100.0;
    if (zoom0 - 1.0).abs() > 1e-6 {
        let _ = webview.zoom(zoom0);
        let _ = pop.set_zoom(zoom0);
        for b in bubs.iter_mut() {
            b.set_zoom(zoom0);
        }
    }
    let eval_proxy = event_loop.create_proxy();
    let main_hwnd = window.hwnd();
    // Test mode: a file whose new contents run in the main page, so pop-ups
    // can be opened without a click. "pop:" in front runs it in the pop-up.
    let cmd_file = std::env::var_os("ETCHER_UI_TEST_CMD").filter(|_| test).map(std::path::PathBuf::from);
    let mut cmd_seen = String::new();
    let mut cmd_check = Instant::now();

    let mut tray: Option<TrayIcon> = None;
    let item_open = MenuItem::with_id("open", "Open Etcher", true, None);
    let item_routing = CheckMenuItem::with_id("routing", "Routing on", true, false, None);
    let item_mic = CheckMenuItem::with_id("mic", "Mute microphone", true, false, None);
    let item_streamer = CheckMenuItem::with_id("streamer", "Streamer mode", true, start.streamer_mode, None);
    let mut capture_on = start.streamer_mode;
    let item_quit = MenuItem::with_id("quit", "Quit Etcher", true, None);
    let mut shown_once = false;
    let mut last_sync = Instant::now() - Duration::from_secs(10);
    let mut tip = String::new();
    // The last look the page asked for, and whether the window was maximised
    // at the last resize. Maximising and restoring leaves stale glass frames
    // behind, so the look is re-asserted when that state flips.
    let mut look = (dark0, start.material.clone(), 0x1e1e2eu32, start.tint);
    let mut last_max = window.is_maximized();
    // tao rewrites the whole window style on every maximise, restore and
    // tray show, and its style table puts WS_CAPTION | WS_SYSMENU back on an
    // undecorated window (the light title strip). Its rewrite has the last
    // word inside the flip, so the caption is taken off again after the flip
    // has finished, on the next event-loop pass.
    let mut pending_flip = false;
    // The window moved or resized since the last save: the rect is written on
    // the next one-second tick, so a killed process still reopens where the
    // owner left it (graceful quits save anyway).
    let mut rect_dirty = false;

    event_loop.run(move |event, _, cf| {
        *cf = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(1000));
        let _keep = &ctx;
        let closed = |n: Option<popup::Note>| {
            if let Some(popup::Note::Closed(kind, seq)) = n {
                let _ = webview.evaluate_script(&format!("window.etcherPopupClosed&&etcherPopupClosed('{kind}',{seq})"));
            }
        };
        match event {
            Event::WindowEvent { window_id, event: pe, .. } if window_id == pop.window.id() => match pe {
                WindowEvent::Focused(f) => pop.focus_changed(f),
                WindowEvent::Moved(p) => pop.moved(p.x, p.y),
                WindowEvent::CloseRequested => closed(pop.hide(false)),
                _ => {}
            },
            // The bubbles' own window events never reach the main window's
            // arms below (those would resize the page to a bubble's size).
            Event::WindowEvent { window_id, .. } if bubs.iter().any(|b| b.window.id() == window_id) => {}
            Event::UserEvent(UserEvent::BubLoaded(i)) => {
                if let Some(b) = bubs.get_mut(i as usize) {
                    b.loaded();
                }
            }
            Event::UserEvent(UserEvent::BubIpc(i, msg)) => {
                let v: Value = serde_json::from_str(&msg).unwrap_or(Value::Null);
                let over = if pop.shown { popup::hwnd_of(&pop.window) } else { popup::hwnd_of(&window) };
                if let Some(b) = bubs.get_mut(i as usize) {
                    match v["t"].as_str().unwrap_or("") {
                        "bubble-ready" => b.ready(&v, over),
                        "bubble-act" => {
                            let id = serde_json::to_string(&v["id"]).unwrap_or_else(|_| "null".into());
                            let _ = webview.evaluate_script(&format!("window.etcherBubbleAct&&etcherBubbleAct({id})"));
                            b.give_back_focus();
                        }
                        "bubble-up" => b.give_back_focus(),
                        _ => {}
                    }
                }
            }
            Event::UserEvent(UserEvent::PopLoaded) => pop.loaded(),
            Event::UserEvent(UserEvent::Eval(to_pop, js)) => {
                let _ = if to_pop { pop.view.evaluate_script(&js) } else { webview.evaluate_script(&js) };
            }
            Event::UserEvent(UserEvent::PopIpc(msg)) => {
                let v: Value = serde_json::from_str(&msg).unwrap_or(Value::Null);
                let seq_ok = v["seq"].as_u64().map_or(true, |s| s == pop.seq);
                match v["t"].as_str().unwrap_or("") {
                    "popup-size" => pop.sized(&v),
                    "popup-pick" if seq_ok && !pop.kind.is_empty() => {
                        let id = serde_json::to_string(&v["id"]).unwrap_or_else(|_| "null".into());
                        let data = serde_json::to_string(&v["data"]).unwrap_or_else(|_| "null".into());
                        let js = format!("window.etcherPopupPick&&etcherPopupPick({id},{data},{})", pop.seq);
                        if v["keep"].as_bool().unwrap_or(false) {
                            let _ = webview.evaluate_script(&js);
                        } else {
                            let n = pop.hide(true);
                            let _ = webview.evaluate_script(&js);
                            closed(n);
                        }
                    }
                    "popup-close" if seq_ok => closed(pop.hide(true)),
                    "relay" => {
                        let name = v["name"].as_str().unwrap_or("");
                        if !name.is_empty() && name.len() < 40 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                            let data = serde_json::to_string(&v["data"]).unwrap_or_else(|_| "null".into());
                            let _ = webview.evaluate_script(&format!("window.etcherPopupEvent&&etcherPopupEvent('{name}',{data})"));
                        }
                    }
                    "drag" => pop.drag(),
                    "tip" => {
                        tip_from_pop = true;
                        bubs[0].show_tip(&window, &pop.window, &v);
                    }
                    "tip-hide" => bubs[0].hide(true),
                    "file" => file_request(&v, main_hwnd, true, &eval_proxy),
                    _ => {}
                }
            }
            Event::NewEvents(StartCause::Init) if test => {}
            Event::NewEvents(StartCause::Init) => {
                let menu = Menu::new();
                let _ = menu.append_items(&[
                    &item_open,
                    &PredefinedMenuItem::separator(),
                    &item_routing,
                    &item_mic,
                    &item_streamer,
                    &PredefinedMenuItem::separator(),
                    &item_quit,
                ]);
                tray = TrayIconBuilder::new()
                    .with_menu(Box::new(menu))
                    .with_menu_on_left_click(false)
                    .with_tooltip("Etcher Audio Router")
                    .with_icon(tray_icon::Icon::from_rgba(icon_rgba(32), 32, 32).expect("icon"))
                    .build()
                    .map_err(|e| applog::error("app", format!("tray icon failed: {e}")))
                    .ok();
            }
            Event::UserEvent(UserEvent::Loaded) => {
                if !shown_once {
                    shown_once = true;
                    if let Some(p) = page_arg.as_deref() {
                        go_page(&webview, p);
                    }
                    if !start_hidden {
                        show(&window, &webview);
                    } else {
                        let _ = webview.evaluate_script("window.__etcherHidden&&window.__etcherHidden(true)");
                    }
                }
            }
            Event::UserEvent(UserEvent::Window(cmd)) => match cmd {
                WindowCmd::Show => show(&window, &webview),
                WindowCmd::Page(p) => {
                    go_page(&webview, &p);
                    show(&window, &webview);
                }
                WindowCmd::Hide => hide(app.as_deref(), &window, &webview),
                WindowCmd::Quit => {
                    save_rect(app.as_deref(), &window);
                    if let Some(a) = app.as_ref() {
                        a.shut_down();
                    }
                    tray.take();
                    *cf = ControlFlow::Exit;
                }
            },
            Event::UserEvent(UserEvent::Tray(TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            })) => {
                if window.is_visible() && !window.is_minimized() {
                    hide(app.as_deref(), &window, &webview);
                } else {
                    show(&window, &webview);
                }
            }
            Event::UserEvent(UserEvent::Tray(_)) => {}
            Event::UserEvent(UserEvent::Menu(_)) if app.is_none() => {}
            Event::UserEvent(UserEvent::Menu(e)) => match e.id.0.as_str() {
                "open" => show(&window, &webview),
                "routing" => {
                    let app = app.as_ref().unwrap();
                    if app.engine.is_running() {
                        app.stop_routing();
                    } else if let Err(e) = app.start_routing() {
                        applog::error("routing", format!("couldn't start routing: {e}"));
                    }
                    last_sync = Instant::now() - Duration::from_secs(10);
                }
                "mic" => {
                    let now = mixer::mic_muted().unwrap_or(false);
                    if let Err(e) = mixer::set_mic_muted(!now) {
                        applog::error("mixer", format!("couldn't change the mic: {e}"));
                    }
                    last_sync = Instant::now() - Duration::from_secs(10);
                }
                "streamer" => {
                    let app = app.as_ref().unwrap();
                    // The file as it is now, not an older copy: the page writes
                    // the whole file every few seconds. A file that can't be
                    // read is left untouched rather than replaced with defaults.
                    if let Some(mut s) = settings::load_saved() {
                        s.streamer_mode = !s.streamer_mode;
                        let on = s.streamer_mode;
                        match app.save_settings(s) {
                            Ok(_) => capture_on = on,
                            Err(e) => applog::error("app", format!("couldn't save streamer mode: {e}")),
                        }
                        apply_capture(window.hwnd(), capture_on);
                        apply_capture(pop.window.hwnd(), capture_on);
                        for b in bubs.iter() {
                            apply_capture(b.window.hwnd(), capture_on);
                        }
                        item_streamer.set_checked(capture_on);
                    } else {
                        applog::error("app", "couldn't read the settings, so streamer mode was left as it is");
                    }
                }
                "quit" => {
                    save_rect(app.as_deref(), &window);
                    if let Some(a) = app.as_ref() {
                        a.shut_down();
                    }
                    tray.take();
                    *cf = ControlFlow::Exit;
                }
                _ => {}
            },
            Event::UserEvent(UserEvent::Ipc(msg)) => {
                let v: Value = serde_json::from_str(&msg).unwrap_or(Value::Null);
                match v["t"].as_str().unwrap_or("") {
                    "look" => {
                        let dark = v["dark"].as_bool().unwrap_or(true);
                        let material = v["material"].as_str().unwrap_or("acrylic").to_string();
                        let native = v["titlebar"].as_str() != Some("custom");
                        let bg = v["bg"]
                            .as_str()
                            .and_then(|h| u32::from_str_radix(h.trim_start_matches('#'), 16).ok())
                            .unwrap_or(0x1e1e2e);
                        // A settings save sends the look again. Re-applying an
                        // unchanged look hid and showed the page: the flicker.
                        let tint = v["tint"].as_f64().map_or(look.3, |t| (t as f32).clamp(0.3, 1.0));
                        let same = (look.0, &look.1, look.2) == (dark, &material, bg) && CUSTOM_FRAME.load(Ordering::Relaxed) != native;
                        if same && tint != look.3 {
                            // Only the tint slider moved: change the colour over
                            // the blur and leave the frame and the page alone.
                            look.3 = tint;
                            if material != "solid" {
                                popup::accent(HWND(window.hwnd() as *mut c_void), 4, glass_colour(bg, tint));
                            }
                        } else if !same {
                            look = (dark, material.clone(), bg, tint);
                            CUSTOM_FRAME.store(!native, Ordering::Relaxed);
                            apply_look(&window, dark, &material, bg, tint);
                            pop.set_dark(dark);
                            for b in bubs.iter() {
                                b.set_dark(dark);
                            }
                            set_menu_mode(dark);
                            let sz = window.inner_size();
                            repaint_kick(&webview, sz.width, sz.height);
                        }
                    }
                    "repaint" => {
                        let sz = window.inner_size();
                        repaint_kick(&webview, sz.width, sz.height);
                    }
                    "popup" => {
                        let n = pop.open(&window, &v);
                        closed(n);
                    }
                    "popup-hide" => {
                        if v["seq"].as_u64().map_or(true, |s| s == pop.seq) {
                            pop.hide(v["animate"].as_bool().unwrap_or(true));
                        }
                    }
                    "file" => file_request(&v, main_hwnd, false, &eval_proxy),
                    "tip" => {
                        tip_from_pop = false;
                        bubs[0].show_tip(&window, &window, &v);
                    }
                    "tip-hide" => bubs[0].hide(true),
                    "toast" => bubs[1].show_toast(&window, &v),
                    "toast-hide" => bubs[1].hide(true),
                    "zoom" => {
                        let z = v["z"].as_f64().unwrap_or(100.0).clamp(50.0, 200.0) / 100.0;
                        let _ = webview.zoom(z);
                        closed(pop.set_zoom(z));
                        for b in bubs.iter_mut() {
                            b.set_zoom(z);
                        }
                    }
                    // The page names the open set, like "Stream night* - Etcher", for the taskbar.
                    "title" => {
                        let t: String = v["text"].as_str().unwrap_or("Etcher Audio Router").chars().take(120).collect();
                        window.set_title(if t.trim().is_empty() { "Etcher Audio Router" } else { &t });
                    }
                    "min" => window.set_minimized(true),
                    "max" => window.set_maximized(!window.is_maximized()),
                    "close" => close_requested(app.as_deref(), &window, &webview, cf, &mut tray),
                    "drag" => {
                        let _ = window.drag_window();
                    }
                    "resize" => {
                        let dir = match v["dir"].as_str().unwrap_or("") {
                            "n" => Some(ResizeDirection::North),
                            "s" => Some(ResizeDirection::South),
                            "e" => Some(ResizeDirection::East),
                            "w" => Some(ResizeDirection::West),
                            "ne" => Some(ResizeDirection::NorthEast),
                            "nw" => Some(ResizeDirection::NorthWest),
                            "se" => Some(ResizeDirection::SouthEast),
                            "sw" => Some(ResizeDirection::SouthWest),
                            _ => None,
                        };
                        if let Some(d) = dir {
                            let _ = window.drag_resize_window(d);
                        }
                    }
                    _ => {}
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                close_requested(app.as_deref(), &window, &webview, cf, &mut tray);
            }
            Event::WindowEvent { event: WindowEvent::Moved(_), .. } => {
                rect_dirty = true;
                closed(pop.main_moved());
                let over = popup::hwnd_of(&window);
                for b in bubs.iter_mut() {
                    b.main_moved(&window, over);
                }
            }
            Event::WindowEvent { event: WindowEvent::Resized(size), .. } => {
                rect_dirty = true;
                closed(pop.main_moved());
                let over = popup::hwnd_of(&window);
                for b in bubs.iter_mut() {
                    b.main_moved(&window, over);
                }
                // Keep the page filling the window through every resize, most
                // of all the maximise flip: the default resize path leaves the
                // old surface behind, which shows as ghost edges.
                let _ = webview.set_bounds(wry::Rect {
                    position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                    size: wry::dpi::PhysicalSize::new(size.width, size.height).into(),
                });
                let maxed = window.is_maximized();
                if maxed != last_max {
                    last_max = maxed;
                    pending_flip = true;
                }
                if window.is_minimized() && app.as_ref().map_or(false, |a| a.settings.lock().unwrap_or_else(|e| e.into_inner()).minimize_to_tray) {
                    window.set_visible(false);
                    let _ = webview.evaluate_script("window.__etcherHidden&&window.__etcherHidden(true)");
                }
            }
            Event::MainEventsCleared => {
                if pending_flip {
                    pending_flip = false;
                    apply_look(&window, look.0, &look.1, look.2, look.3);
                    let sz = window.inner_size();
                    repaint_kick(&webview, sz.width, sz.height);
                    unsafe {
                        let _ = DwmFlush();
                        let _ = InvalidateRect(HWND(window.hwnd() as *mut c_void), None, false);
                    }
                }
            }
            _ => {}
        }
        // The pop-up: animation frames, focus-loss closes, and closing it
        // when the main window goes away.
        if (pop.shown || !pop.kind.is_empty()) && (!window.is_visible() || window.is_minimized()) {
            closed(pop.hide(false));
        }
        if !window.is_visible() || window.is_minimized() {
            for b in bubs.iter_mut().filter(|b| b.is_up()) {
                b.hide(false);
            }
        }
        if tip_from_pop && !pop.shown && bubs[0].is_up() {
            bubs[0].hide(false);
        }
        let (mut busy, n) = pop.step();
        closed(n);
        for b in bubs.iter_mut() {
            busy |= b.step();
        }
        if busy {
            *cf = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(8));
        }
        if let Some(f) = cmd_file.as_ref() {
            if cmd_check.elapsed() >= Duration::from_millis(400) {
                cmd_check = Instant::now();
                if let Ok(s) = std::fs::read_to_string(f) {
                    if s != cmd_seen {
                        cmd_seen = s.clone();
                        let body = s.trim_start_matches('\u{feff}');
                        // A first line "#n" makes each write unique; the rest runs.
                        let body = body.split_once('\n').filter(|(h, _)| h.starts_with('#')).map_or(body, |(_, b)| b);
                        match body.strip_prefix("pop:") {
                            Some(js) => {
                                let _ = pop.view.evaluate_script(js);
                            }
                            None => {
                                let _ = webview.evaluate_script(body);
                            }
                        }
                    }
                }
            }
            if !busy {
                *cf = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(400));
            }
        }
        if last_sync.elapsed() >= Duration::from_millis(1000) {
            last_sync = Instant::now();
            if rect_dirty {
                rect_dirty = false;
                save_rect(app.as_deref(), &window);
            }
            let (on, n) = app.as_ref().map_or((false, 0), |a| a.routing_summary());
            item_routing.set_checked(on);
            item_mic.set_checked(mixer::mic_muted().unwrap_or(false));
            let want = app.as_ref().map_or(capture_on, |a| {
                a.settings.lock().unwrap_or_else(|e| e.into_inner()).streamer_mode
            });
            if want != capture_on {
                capture_on = want;
                apply_capture(window.hwnd(), want);
                apply_capture(pop.window.hwnd(), want);
                for b in bubs.iter() {
                    apply_capture(b.window.hwnd(), want);
                }
            }
            item_streamer.set_checked(capture_on);
            let t = if on {
                format!("Etcher: routing on, {n} route{}", if n == 1 { "" } else { "s" })
            } else {
                "Etcher: routing off".to_string()
            };
            if t != tip {
                if let Some(tr) = tray.as_ref() {
                    let _ = tr.set_tooltip(Some(&t));
                }
                tip = t;
            }
        }
    });
}

/// Keeps one of Etcher's own windows out of clips and screen shares when
/// Streamer mode is on. The window still draws on screen.
fn apply_capture(hwnd: isize, on: bool) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = SetWindowDisplayAffinity(HWND(hwnd as *mut c_void), if on { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE });
    }
}

fn close_requested(app: Option<&App>, window: &Window, webview: &wry::WebView, cf: &mut ControlFlow, tray: &mut Option<TrayIcon>) {
    let Some(app) = app else {
        *cf = ControlFlow::Exit;
        return;
    };
    if app.settings.lock().unwrap_or_else(|e| e.into_inner()).close_to_tray {
        hide(Some(app), window, webview);
    } else {
        save_rect(Some(app), window);
        app.shut_down();
        tray.take();
        *cf = ControlFlow::Exit;
    }
}

fn show(window: &Window, webview: &wry::WebView) {
    if test_mode() {
        // Shown, never activated: a check window must not take focus. The
        // window was built not to take focus, so this shows it without
        // activating, and the window library still knows it is visible.
        window.set_visible(true);
    } else {
        window.set_visible(true);
        if window.is_minimized() {
            window.set_minimized(false);
        }
        window.set_focus();
    }
    let _ = webview.evaluate_script("window.__etcherHidden&&window.__etcherHidden(false)");
}

fn hide(app: Option<&App>, window: &Window, webview: &wry::WebView) {
    save_rect(app, window);
    window.set_visible(false);
    let _ = webview.evaluate_script("window.__etcherHidden&&window.__etcherHidden(true)");
}

/// `{"t":"file",id,mode,title,name,ext}`: the Windows file picker on its own
/// thread (mode "folder" picks a folder); the answer runs as `etcherFileResult(id, path or null)`.
fn file_request(v: &Value, owner: isize, to_pop: bool, proxy: &tao::event_loop::EventLoopProxy<UserEvent>) {
    let id = serde_json::to_string(&v["id"]).unwrap_or_else(|_| "null".into());
    let save = v["mode"].as_str() == Some("save");
    let folder = v["mode"].as_str() == Some("folder");
    let title = v["title"].as_str().unwrap_or("").to_string();
    let name = v["name"].as_str().unwrap_or("").to_string();
    let ext = v["ext"].as_str().unwrap_or("").to_string();
    let dir = v["dir"].as_str().unwrap_or("").to_string();
    let p = proxy.clone();
    std::thread::Builder::new()
        .name("file-picker".into())
        .spawn(move || {
            let r = popup::file_dialog(owner, save, folder, &title, &name, &ext, &dir);
            let path = serde_json::to_string(&r).unwrap_or_else(|_| "null".into());
            let _ = p.send_event(UserEvent::Eval(to_pop, format!("window.etcherFileResult&&etcherFileResult({id},{path})")));
        })
        .ok();
}

fn save_rect(app: Option<&App>, window: &Window) {
    let Some(app) = app else { return };
    if !window.is_visible() || window.is_minimized() {
        return;
    }
    // The file, not the copy in memory: a tray change may have written it
    // since this copy was last saved. Skip when it can't be read, so the
    // window position is never saved over a file that came back as defaults.
    let Some(mut s) = settings::load_saved() else { return };
    if window.is_maximized() {
        match s.window.as_mut() {
            Some(r) => r.maximized = true,
            None => return,
        }
    } else {
        let Ok(p) = window.outer_position() else { return };
        let sz = window.inner_size();
        s.window = Some(WindowRect { x: p.x, y: p.y, w: sz.width, h: sz.height, maximized: false });
    }
    let _ = app.save_settings(s);
}

/// WebView2 keeps stale pixels over areas that stop being painted: a maximise
/// flip, the page list folding, a settings change. A one-pixel bounds nudge
/// plus a hide/show cycle makes it rebuild the whole surface, and DWM
/// recomposites at once.
fn repaint_kick(webview: &wry::WebView, w: u32, h: u32) {
    let _ = webview.set_bounds(wry::Rect {
        position: wry::dpi::PhysicalPosition::new(0, 0).into(),
        size: wry::dpi::PhysicalSize::new(w.saturating_sub(1).max(1), h).into(),
    });
    let _ = webview.set_visible(false);
    let _ = webview.set_bounds(wry::Rect {
        position: wry::dpi::PhysicalPosition::new(0, 0).into(),
        size: wry::dpi::PhysicalSize::new(w.max(1), h.max(1)).into(),
    });
    let _ = webview.set_visible(true);
}

fn dwm_set<T>(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, v: &T) {
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, attr, v as *const T as *const c_void, std::mem::size_of::<T>() as u32);
    }
}

/// The glass: dark or light frame, rounded corners, and the chosen Windows
/// material behind the whole window. Solid paints the theme colour instead,
/// title bar included, so nothing shows a seam.
fn apply_look(window: &Window, dark: bool, material: &str, bg: u32, tint: f32) {
    let hwnd = HWND(window.hwnd() as *mut c_void);
    let custom = CUSTOM_FRAME.load(Ordering::Relaxed);
    dwm_set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &(dark as i32));
    dwm_set(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &0i32);
    // Windows must keep drawing the frame itself. If it ever falls back to its
    // old painter, that painter draws the light caption and cuts a window shape.
    dwm_set(hwnd, DWMWINDOWATTRIBUTE(2), &2i32);
    unsafe {
        // Etcher's own bar: no system menu, so Windows draws no caption buttons
        // of its own under the page's. frame_guard keeps it off and pulls the
        // page up over the caption; the frame itself is never removed.
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let want = if custom { style & !WS_SYSMENU.0 } else { style | WS_SYSMENU.0 } | WS_CAPTION.0 | WS_THICKFRAME.0;
        if want != style {
            SetWindowLongPtrW(hwnd, GWL_STYLE, want as isize);
        }
        let _ = SetWindowPos(hwnd, HWND::default(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
    dwm_set(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND);
    let solid = material == "solid";
    GLASS.store(!solid, Ordering::Relaxed);
    let m = if solid { MARGINS::default() } else { MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 } };
    // Never Windows' own acrylic or Mica: they turn light grey without focus.
    dwm_set(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &DWM_SYSTEMBACKDROP_TYPE(1));
    // Off first: Windows ignores the same accent sent twice, and a window that
    // has lived for hours can lose its blur. Off then on is a real change.
    popup::accent(hwnd, 0, 0);
    unsafe {
        let rgn = CreateRectRgn(0, 0, -1, -1);
        let bb = DWM_BLURBEHIND { dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION, fEnable: BOOL(1), hRgnBlur: rgn, fTransitionOnMaximized: BOOL(0) };
        let _ = DwmEnableBlurBehindWindow(hwnd, &bb);
        let _ = DeleteObject(HGDIOBJ(rgn.0));
        let _ = DwmExtendFrameIntoClientArea(hwnd, &m);
    }
    // COLORREF is 0x00BBGGRR.
    let bgr: u32 = ((bg & 0xff) << 16) | (bg & 0xff00) | ((bg >> 16) & 0xff);
    if solid {
        // The page paints the theme colour; the caption matches it.
        dwm_set(hwnd, DWMWA_CAPTION_COLOR, &bgr);
    } else {
        // One sheet: the same blur and the same tint behind the title bar and
        // the page, so there is no join between them.
        popup::accent(hwnd, 4, glass_colour(bg, tint));
        dwm_set(hwnd, DWMWA_CAPTION_COLOR, &0xFFFF_FFFEu32);
    }
    // Repaint the frame, and the window's own surface under the page (black
    // on glass, see frame_guard), now that GLASS says which.
    unsafe {
        let _ = RedrawWindow(hwnd, None, HRGN::default(), RDW_FRAME | RDW_ERASE | RDW_INVALIDATE | RDW_UPDATENOW);
    }
}

/// The tint over the blur as 0xAABBGGRR: the theme's base colour at `tint`.
fn glass_colour(bg: u32, tint: f32) -> u32 {
    let a = (tint.clamp(0.3, 1.0) * 255.0).round() as u32;
    (a << 24) | ((bg & 0xff) << 16) | (bg & 0xff00) | ((bg >> 16) & 0xff)
}

/// True while the window wears Etcher's own title bar (no Windows frame).
static CUSTOM_FRAME: AtomicBool = AtomicBool::new(false);
/// The window is on glass (not the solid material): see frame_guard.
static GLASS: AtomicBool = AtomicBool::new(false);

/// With Etcher's own title bar, Windows must never paint its frame. It still
/// tries: on focus changes, on theme repaints, and every time the window's
/// title or icon changes it draws the old light caption straight onto the
/// window (the light blue strip, and the stray frame edge down the middle
/// left over from an earlier window size). Answer those without painting.
unsafe extern "system" fn frame_guard(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    const WM_NCACTIVATE: u32 = 0x0086;
    const WM_STYLECHANGING: u32 = 0x007C;
    const WM_NCCALCSIZE: u32 = 0x0083;
    const WM_ACTIVATE: u32 = 0x0006;
    const WM_DWMCOLORIZATIONCOLORCHANGED: u32 = 0x0320;
    // A title bar colour mod paints its flat colour over the caption every
    // time the window gains or loses focus (it hooks DefWindowProc). On glass
    // that leaves a dark band above a lighter page, so the caption colour goes
    // back to none right after, and the title bar stays one sheet with the page.
    const WM_ERASEBKGND: u32 = 0x0014;
    // On glass the window's own surface must be clear black under the page:
    // left unpainted, Windows shows the blur without its tint, so the body
    // reads lighter than the title bar above it (two sheets).
    if msg == WM_ERASEBKGND && GLASS.load(Ordering::Relaxed) {
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        FillRect(HDC(wp.0 as *mut c_void), &rc, HBRUSH(GetStockObject(BLACK_BRUSH).0));
        return LRESULT(1);
    }
    if matches!(msg, WM_ACTIVATE | WM_NCACTIVATE | WM_DWMCOLORIZATIONCOLORCHANGED) && GLASS.load(Ordering::Relaxed) {
        let r = DefSubclassProc(hwnd, msg, wp, lp);
        dwm_set(hwnd, DWMWA_CAPTION_COLOR, &0xFFFF_FFFEu32);
        return r;
    }
    if !CUSTOM_FRAME.load(Ordering::Relaxed) {
        return DefSubclassProc(hwnd, msg, wp, lp);
    }
    match msg {
        // The page covers the caption: keep the side and bottom frame Windows
        // works out, put the top back where the window starts. A maximised
        // window hangs past the screen by its frame, so the top then moves in
        // by the same amount as the sides.
        WM_NCCALCSIZE if wp.0 != 0 => {
            let p = lp.0 as *mut NCCALCSIZE_PARAMS;
            let (top, left) = ((*p).rgrc[0].top, (*p).rgrc[0].left);
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            (*p).rgrc[0].top = if IsZoomed(hwnd).as_bool() { top + ((*p).rgrc[0].left - left) } else { top };
            r
        }
        // Whatever rewrites the style (tao re-showing the window from the tray,
        // a maximise), the system menu stays off in this mode.
        WM_STYLECHANGING if wp.0 as i32 == GWL_STYLE.0 => {
            let ss = lp.0 as *mut STYLESTRUCT;
            (*ss).styleNew &= !WS_SYSMENU.0;
            DefSubclassProc(hwnd, msg, wp, lp)
        }
        _ => DefSubclassProc(hwnd, msg, wp, lp),
    }
}

/// Dark or light tray menus, through uxtheme's unnamed SetPreferredAppMode.
fn set_menu_mode(dark: bool) {
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        if let Some(f) = GetProcAddress(lib, PCSTR(135 as *const u8)) {
            let set: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set(if dark { 2 } else { 3 });
        }
        if let Some(f) = GetProcAddress(lib, PCSTR(136 as *const u8)) {
            let flush: extern "system" fn() = std::mem::transmute(f);
            flush();
        }
    }
}

/// Switch the page, from a name already checked against serve::PAGES.
fn go_page(webview: &wry::WebView, page: &str) {
    if serve::PAGES.contains(&page) {
        let _ = webview.evaluate_script(&format!("window.__etcherGo&&window.__etcherGo('{page}')"));
    }
}

/// A second launch: tell the running copy to show itself, on a page if asked.
fn show_running_copy(page: Option<&str>) {
    let _ = match page {
        Some(p) => remote::post("/app/window/page", &serde_json::json!({ "page": p })),
        None => remote::post("/app/window/show", &serde_json::json!({})),
    };
}

/// The app icon, drawn in code: three level bars in the blue to mauve
/// gradient on a clear background. No plate behind them (owner, 2026-11-26:
/// our icons are the glyph alone, like the wallpaper button).
fn icon_rgba(n: u32) -> Vec<u8> {
    let s = n as f32;
    let (a, b) = ([0x89, 0xb4, 0xfa], [0xcb, 0xa6, 0xf7]);
    // The bars the plate used to carry, 1.4x about the centre so they fill the icon.
    let (k, cx, cy) = (1.4f32, 0.5f32, 0.51f32);
    let bars = [(0.25f32, 0.48f32), (0.44, 0.26), (0.63, 0.38)];
    let (bw, bottom) = (0.12f32, 0.76f32);
    let mut px = vec![0u8; (n * n * 4) as usize];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let mut cov = 0.0f32;
            for (bx, top) in bars {
                let l = (cx + (bx - cx) * k) * s;
                let rr = (cx + (bx + bw - cx) * k) * s;
                let tp = (cy + (top - cy) * k) * s;
                let bt = (cy + (bottom - cy) * k) * s;
                let inside = (fx - l).min(rr - fx).min(fy - tp).min(bt - fy);
                cov = cov.max((inside + 0.5).clamp(0.0, 1.0));
            }
            if cov <= 0.0 {
                continue;
            }
            let t = ((fx + fy) / (2.0 * s)).clamp(0.0, 1.0);
            let i = ((y * n + x) * 4) as usize;
            for j in 0..3 {
                px[i + j] = (a[j] as f32 + (b[j] as f32 - a[j] as f32) * t) as u8;
            }
            px[i + 3] = (cov * 255.0) as u8;
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crashing_page_reloads_three_times_a_minute_at_most() {
        let t = Instant::now();
        let mut seen = Vec::new();
        assert!((0..3).all(|i| may_reload(&mut seen, t + Duration::from_secs(i))));
        assert!(!may_reload(&mut seen, t + Duration::from_secs(4)));
        assert!(may_reload(&mut seen, t + Duration::from_secs(61)));
    }
}
