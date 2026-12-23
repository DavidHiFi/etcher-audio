//! VST3 plugin hosting: find the installed plugins, load one into a chain, run
//! it on the route's sound, save and restore its settings, open its own window,
//! and bring the plugin racks over from an Ableton set.
//!
//! Threads: everything except audio runs on one plugin thread with its own
//! Windows message loop (loading, settings, windows), the way a DAW's main
//! thread does it. The router thread only calls `process`.

pub mod als;
pub mod editor;
pub mod host;
pub mod live;
pub mod module;
pub mod plugin;
pub mod scan;
pub mod cli;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

use vst3::Steinberg::TUID;

// ---------------------------------------------------------------- class ids

/// A class id as 32 hex digits: the four 32-bit words of Steinberg's
/// INLINE_UID, which is also the order Ableton saves as Fields.0 to 3.
pub fn uid_string(t: &TUID) -> String {
    let b: [u8; 16] = t.map(|x| x as u8);
    let l1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let l2 = ((b[5] as u32) << 24) | ((b[4] as u32) << 16) | ((b[7] as u32) << 8) | b[6] as u32;
    let l3 = u32::from_be_bytes([b[8], b[9], b[10], b[11]]);
    let l4 = u32::from_be_bytes([b[12], b[13], b[14], b[15]]);
    format!("{l1:08X}{l2:08X}{l3:08X}{l4:08X}")
}

pub fn uid_words(s: &str) -> Option<[u32; 4]> {
    let s: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if s.len() != 32 {
        return None;
    }
    let w = |i: usize| u32::from_str_radix(&s[i * 8..i * 8 + 8], 16).ok();
    Some([w(0)?, w(1)?, w(2)?, w(3)?])
}

pub fn parse_uid(s: &str) -> Option<TUID> {
    let [a, b, c, d] = uid_words(s)?;
    Some(vst3::uid(a, b, c, d))
}

// ---------------------------------------------------------------- plugin thread

type Job = Box<dyn FnOnce() + Send>;

struct UiThread {
    tx: Sender<Job>,
    tid: u32,
}

static UI: OnceLock<UiThread> = OnceLock::new();

const WM_JOBS: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 0x51;

fn ui() -> &'static UiThread {
    UI.get_or_init(|| {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::*;
        let (tx, rx) = channel::<Job>();
        let (ready_tx, ready_rx) = channel::<u32>();
        std::thread::Builder::new()
            .name("etcher-plugins".into())
            .spawn(move || unsafe {
                // Plugin windows use drag and drop and web views, which want OLE.
                let _ = windows::Win32::System::Ole::OleInitialize(None);
                let mut msg = MSG::default();
                // Make this thread's message queue before anyone posts to it.
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                let _ = ready_tx.send(GetCurrentThreadId());
                loop {
                    let r = GetMessageW(&mut msg, None, 0, 0);
                    if r.0 <= 0 {
                        break;
                    }
                    if msg.hwnd.0.is_null() && msg.message == WM_JOBS {
                        while let Ok(job) = rx.try_recv() {
                            // One plugin panicking must not kill the thread
                            // every other plugin shares: log it and carry on
                            // with the next job. (A native crash is still
                            // fatal to the process — that is what the scan
                            // child and the loading marker are for.)
                            if catch_unwind(AssertUnwindSafe(job)).is_err() {
                                crate::applog::warn("plugins", "a plugin job panicked on the plugin thread; it was dropped and the other plugins carry on");
                            }
                        }
                        continue;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .expect("plugin thread");
        let tid = ready_rx.recv().unwrap_or(0);
        UiThread { tx, tid }
    })
}

fn on_ui_thread() -> bool {
    let t = ui();
    t.tid == unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
}

/// Run slow work that is not the plugin thread's (finding a plugin's file, or
/// waiting for its knobs to settle) without the caller starting a thread: the
/// caller may be the mix thread. Each job still gets a thread of its own, so
/// one slow job never holds up another.
pub fn off_thread(name: &'static str, f: impl FnOnce() + Send + 'static) {
    static STARTER: OnceLock<Sender<(&'static str, Job)>> = OnceLock::new();
    let tx = STARTER.get_or_init(|| {
        let (tx, rx) = channel::<(&'static str, Job)>();
        let _ = std::thread::Builder::new().name("etcher-plugin-starter".into()).spawn(move || {
            for (name, job) in rx {
                let held = std::sync::Arc::new(Mutex::new(Some(job)));
                let mine = std::sync::Arc::clone(&held);
                let run = move || {
                    let job = mine.lock().unwrap().take();
                    if let Some(job) = job {
                        if catch_unwind(AssertUnwindSafe(job)).is_err() {
                            crate::applog::warn("plugins", format!("{name}: a plugin job panicked and was dropped"));
                        }
                    }
                };
                // Windows would not give us a thread: do it here, late but done.
                if std::thread::Builder::new().name(name.into()).spawn(run.clone()).is_err() {
                    run();
                }
            }
        });
        tx
    });
    if tx.send((name, Box::new(f))).is_err() {
        crate::applog::warn("plugins", format!("{name}: the starter thread is gone; a plugin job was dropped"));
    }
}

/// Why a plugin is not working, for the page. The mix thread asks "is
/// anything wrong?" and clears it without waiting for whoever is reading or
/// writing the words.
#[derive(Default)]
pub struct Fault {
    set: std::sync::atomic::AtomicBool,
    text: Mutex<String>,
}

impl Fault {
    pub fn is_set(&self) -> bool {
        self.set.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn clear(&self) {
        self.set.store(false, std::sync::atomic::Ordering::Release);
    }

    /// Takes a lock: never from the mix thread.
    pub fn set(&self, why: String) {
        let mut t = self.text.lock().unwrap();
        self.set.store(!why.is_empty(), std::sync::atomic::Ordering::Release);
        *t = why;
    }

    /// Takes a lock: never from the mix thread.
    pub fn text(&self) -> String {
        let t = self.text.lock().unwrap();
        if self.is_set() { t.clone() } else { String::new() }
    }

    #[cfg(test)]
    pub fn hold(&self) -> std::sync::MutexGuard<'_, String> {
        self.text.lock().unwrap()
    }
}

/// Run `f` on the plugin thread without waiting.
pub fn post_ui(f: impl FnOnce() + Send + 'static) {
    let t = ui();
    if t.tx.send(Box::new(f)).is_err() {
        crate::applog::warn("plugins", "the plugin thread is gone; a plugin job was dropped");
        return;
    }
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
            t.tid,
            WM_JOBS,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        );
    }
}

fn panic_text(e: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = e.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = e.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// Run `f` on the plugin thread and wait for its answer. A panicking job
/// is caught, logged, and re-raised in the caller with a clear message
/// (the signature has no error channel); the plugin thread itself carries
/// on for the next job.
pub fn on_ui<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    if on_ui_thread() {
        return f();
    }
    let (tx, rx) = channel();
    post_ui(move || {
        let out = catch_unwind(AssertUnwindSafe(f)).map_err(|e| panic_text(e));
        let _ = tx.send(out);
    });
    match rx.recv() {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => panic!("plugin job panicked on the plugin thread: {e}"),
        Err(_) => panic!("plugin thread stopped"),
    }
}

/// Like `on_ui`, but gives up waiting after `secs` (the job still finishes).
/// A panicking job answers `None`, like a timeout, so callers surface
/// "still loading" instead of hanging or dying.
pub fn on_ui_timeout<R: Send + 'static>(secs: u64, f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    if on_ui_thread() {
        return catch_unwind(AssertUnwindSafe(f)).ok();
    }
    let (tx, rx) = channel();
    post_ui(move || {
        let out = catch_unwind(AssertUnwindSafe(f)).map_err(|e| panic_text(e));
        let _ = tx.send(out);
    });
    match rx.recv_timeout(std::time::Duration::from_secs(secs)) {
        Ok(Ok(r)) => Some(r),
        _ => None,
    }
}

pub fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn unb64(s: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s.trim()).map_err(|e| format!("saved plugin state is not valid base64: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uid_round_trips_through_bytes() {
        let s = "ED57BD725C60467EA64DD2F400758B6F";
        let t = parse_uid(s).unwrap();
        assert_eq!(uid_string(&t), s);
        // Windows keeps the first three groups in GUID byte order.
        assert_eq!(t[0] as u8, 0x72);
        assert_eq!(t[4] as u8, 0x60);
        assert_eq!(t[6] as u8, 0x7E);
        assert_eq!(t[8] as u8, 0xA6);
    }

    #[test]
    fn a_panicking_job_does_not_kill_the_plugin_thread() {
        let out: Option<i32> = on_ui_timeout(10, || panic!("boom in test"));
        assert_eq!(out, None);
        // The very next job still runs.
        assert_eq!(on_ui_timeout(10, || 42), Some(42));
    }

    #[test]
    fn base64_round_trips() {
        let b = vec![0u8, 1, 2, 250, 255];
        assert_eq!(unb64(&b64(&b)).unwrap(), b);
    }
}
