//! Etcher's local server: the app page and its /app API, bound to 127.0.0.1
//! only. The tray app shows this page in its window; the command line's
//! `serve` opens the same page in a browser, and the command line and the
//! assistant tools drive the running app through the same API.

use crate::cables::Cables;
use crate::editor::Reply;
use crate::engine::Engine;
use crate::fx::{self, catalogue, Bank, FxFile};
use crate::router::{self, SourceSpec};
use crate::session::{self, Group, Return, Session, Track, MASTER};
use crate::settings::{self, Settings};
use crate::wasapi::{self, Flow};
use crate::{applog, mixer, procs};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub const DEFAULT_UI_PORT: u16 = 8768;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const PAGE: &str = include_str!("../ui/index.html");
include!(concat!(env!("OUT_DIR"), "/ui_files.rs"));
const KOFI: &str = "https://ko-fi.com/DavidHiFi";
const REPO: &str = "https://github.com/DavidHiFi/etcher-audio";

/// What the page or the tray can ask the window to do.
#[derive(Clone, Debug, PartialEq)]
pub enum WindowCmd {
    Show,
    Hide,
    Quit,
    /// Show the window on one page, like "mixer" or "routing".
    Page(String),
}

/// The pages the window can open on.
pub const PAGES: &[&str] = &["mixer", "editor", "apps", "effects", "presets", "devices", "health", "log", "settings"];

/// Page names older builds and shortcuts used, and where they live now.
fn page_name(p: &str) -> &str {
    match p {
        "channels" | "routing" | "routes" => "mixer",
        "volume" => "apps",
        p => p,
    }
}

pub type WindowFn = Box<dyn Fn(WindowCmd) + Send + Sync>;

pub struct App {
    pub engine: Engine,
    pub settings: Mutex<Settings>,
    /// The mixer session: tracks, returns and the master. Every change goes
    /// through `edit`, which checks it, saves it and hands it to the mixer.
    session: Mutex<Session>,
    /// Etcher's virtual cables: our names, bound to real endpoints.
    pub cables: Mutex<Cables>,
    /// Decoded clip sounds, so a press plays at once.
    pub clip_cache: crate::clips::Cache,
    window: Mutex<Option<WindowFn>>,
    /// True inside the tray app (window commands and start-with-Windows work).
    pub shell: bool,
    pub port: AtomicU16,
    /// Goes up on every session change, so the page knows when to reload it.
    rev: AtomicU64,
    /// Ctrl+Z and Ctrl+Y: the mixer and effects from before each change.
    history: Arc<Mutex<crate::undo::History>>,
    /// True when autosave is off and the session has changes not yet on disk.
    unsaved: std::sync::atomic::AtomicBool,
    /// Serialises a whole edit against a whole undo/redo, so the two can
    /// never interleave (take, apply a half, then push the inverse).
    serial: Mutex<()>,
    /// Last client sequence number applied per strip (session/set), so a
    /// throttled fader post that lands late cannot snap the value back.
    set_seq: Mutex<HashMap<String, u64>>,
}

/// Lock, recovering a poisoned mutex instead of panicking: one panic while
/// holding a lock must not brick the API until a restart.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl App {
    pub fn new(shell: bool) -> Arc<Self> {
        settings::seed();
        crate::sets::first_start_from_default(&crate::sets::Dirs::live());
        let st = settings::load();
        crate::wasapi::set_latency_ms(st.latency_ms);
        crate::pool::set_enabled(st.parallel_mix);
        crate::fx::set_plugin_sleep_s(st.plugin_sleep_s);
        crate::fx::set_plugin_unload_off(st.plugin_unload_off);
        crate::fx::set_repeat_history_ms(st.beat_repeat_history_ms);
        crate::fx::set_looper_max_ms(st.looper_max_ms);
        crate::fx::set_tempo_bpm(st.tempo_bpm);
        crate::wasapi::set_exclusive(st.exclusive_mode);
        crate::asio::set_wanted_rate(st.asio_sample_rate);
        let history = Arc::new(Mutex::new(crate::undo::History::with_depth(st.undo_depth as usize)));
        let bank = load_bank();
        let h = Arc::clone(&history);
        bank.on_change(Box::new(move |old, new| lock(&h).fx_changed(old, new)));
        Arc::new(Self {
            engine: Engine::new(bank),
            settings: Mutex::new(st),
            session: Mutex::new(load_session()),
            cables: Mutex::new(Cables::load(&settings::dir().join("cables.json"))),
            clip_cache: crate::clips::Cache::default(),
            window: Mutex::new(None),
            shell,
            port: AtomicU16::new(0),
            rev: AtomicU64::new(0),
            history,
            unsaved: std::sync::atomic::AtomicBool::new(false),
            serial: Mutex::new(()),
            set_seq: Mutex::new(HashMap::new()),
        })
    }

    /// Write a changed session to disk when autosave is on; otherwise only
    /// mark it unsaved, for an explicit save later.
    fn keep(&self, s: &Session) -> Result<(), String> {
        // A session file that couldn't be read is left alone, so edits stay in memory.
        let p = session::path();
        if lock(&self.settings).autosave && !session::held(&p) {
            session::save(&p, s)?;
            self.unsaved.store(false, Ordering::Relaxed);
        } else {
            self.unsaved.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Write the session in memory to disk now, autosave or not.
    pub fn save_session(&self) -> Result<std::path::PathBuf, String> {
        // Plug-in windows may have moved knobs the bank has not heard about;
        // harvest their state first, as Live reads it on save.
        crate::vst3::live::harvest_all(self.bank());
        self.write_session()
    }

    /// Write the session in memory to disk as it is, without asking plug-in
    /// windows for their knobs. Used after a whole set is put in place (open,
    /// new, revert), where an open window still holds the replaced settings.
    pub fn write_session(&self) -> Result<std::path::PathBuf, String> {
        // Written under the lock, so an edit landing mid-write can never be overwritten by this older copy.
        let s = lock(&self.session);
        let p = session::path();
        session::save(&p, &s)?;
        self.unsaved.store(false, Ordering::Relaxed);
        Ok(p)
    }

    /// Changes held in memory that are not on disk yet.
    pub fn session_unsaved(&self) -> bool {
        self.unsaved.load(Ordering::Relaxed)
    }

    pub fn bank(&self) -> &Arc<Bank> {
        self.engine.bank()
    }

    pub fn set_window(&self, f: WindowFn) {
        *lock(&self.window) = Some(f);
    }

    fn window(&self, cmd: WindowCmd) -> bool {
        match lock(&self.window).as_ref() {
            Some(f) => {
                f(cmd);
                true
            }
            None => false,
        }
    }

    /// A copy of the session as it stands.
    pub fn session(&self) -> Session {
        lock(&self.session).clone()
    }

    /// Turn the mixer on. Used by the page, the tray and "start on open".
    pub fn start_routing(&self) -> Result<(), String> {
        let (cue, pdc) = { let s = lock(&self.settings); (s.cue_device.clone(), s.pdc_on) };
        self.engine.start(self.session(), &cue, pdc)
    }

    pub fn stop_routing(&self) {
        self.engine.stop();
    }

    /// Quitting: changes held back by autosave off are written first, so closing never loses them.
    pub fn shut_down(&self) {
        // Even with nothing session-side waiting, plug-in knob moves must land.
        crate::vst3::live::harvest_all(self.bank());
        if self.session_unsaved() {
            match self.save_session() {
                Ok(_) => applog::info("app", "saved the changes waiting in memory before quitting"),
                Err(e) => applog::error("app", format!("couldn't save before quitting: {e}")),
            }
        }
        self.stop_routing();
    }

    /// Ctrl+Alt+Shift+R, like Live: stop the mixer and start it again with
    /// the same session. Starting always stops first.
    pub fn restart_routing(&self) -> Result<(), String> {
        applog::info("engine", "restarting the audio engine");
        self.start_routing()
    }

    /// Ctrl+Z (or Ctrl+Y with `redo`): put the mixer and effects back to how
    /// they were before the last change. The state it replaces goes on the
    /// other list, so the step can be taken again.
    pub fn undo(&self, redo: bool) -> Result<Value, (u16, String)> {
        // Held across take + apply + push, and taken by `edit`, so a second
        // undo or a fresh edit cannot land between the halves of this one.
        let _ser = lock(&self.serial);
        let (step, rev) = {
            let mut h = lock(&self.history);
            // An undo must never run inside an open group: seal it first, so
            // the step taken is that group's, whole.
            if h.in_group() {
                h.commit_group();
            }
            let step = if redo { h.take_redo() } else { h.take_undo() };
            let rev = h.revision();
            (step, rev)
        };
        let Some(step) = step else {
            let (left, ahead) = lock(&self.history).counts();
            return Ok(json!({"done": false, "left": left, "ahead": ahead}));
        };
        let label = step.label.clone();
        let mut was = crate::undo::Step::new(None, None, label.clone());
        let applied = (|| -> Result<(), String> {
            if let Some(s) = &step.session {
                s.check()?;
                let mut cur = lock(&self.session);
                // Swap first, so a failure below still leaves memory and disk
                // agreeing; the rollback under `applied` puts `was` back.
                was.session = Some(std::mem::replace(&mut *cur, s.clone()));
                self.keep(s)?;
                self.engine.update(s);
                self.rev.fetch_add(1, Ordering::Relaxed);
            }
            if let Some(f) = &step.fx {
                was.fx = Some(self.bank().restore(f.clone())?);
                self.rev.fetch_add(1, Ordering::Relaxed);
            }
            Ok(())
        })();
        if let Err(e) = applied {
            // Half applied (the mixer but not the effects): put the mixer back too, so the
            // whole step stays on its list and nothing of it is lost.
            if let Some(old) = was.session.take() {
                let mut cur = lock(&self.session);
                let _ = self.keep(&old);
                self.engine.update(&old);
                *cur = old;
                self.rev.fetch_add(1, Ordering::Relaxed);
            }
            lock(&self.history).put_back(step, redo);
            return Err((409, e));
        }
        // Belt and braces on top of the serial lock: finish only if no other
        // history change landed while this step was being applied.
        let mut h = lock(&self.history);
        let stale = if redo { h.push_undo_checked(was, rev) } else { h.push_redo_checked(was, rev) };
        if stale.is_some() {
            h.put_back(step, redo);
            drop(h);
            return Err((409, format!("another change landed while {} {label} was being applied; try again", if redo { "redo" } else { "undo" })));
        }
        let (left, ahead) = h.counts();
        drop(h);
        self.sync_clips();
        applog::info("undo", format!("{} {label}", if redo { "redo" } else { "undo" }));
        Ok(json!({"done": true, "label": label, "left": left, "ahead": ahead}))
    }

    /// Whether the mixer is on, and how many tracks are playing.
    pub fn routing_summary(&self) -> (bool, usize) {
        let s = lock(&self.session);
        let n = s.tracks.iter().filter(|t| !t.mute && (t.from.is_some() || t.is_midi())).count();
        (self.engine.is_running(), n)
    }

    /// Change the session: check it, save it, and swap it into the running
    /// mixer without a restart. Nothing changes if any step fails.
    pub fn edit<R>(&self, f: impl FnOnce(&mut Session) -> Result<R, String>) -> Result<R, (u16, String)> {
        let _ser = lock(&self.serial);
        let mut cur = lock(&self.session);
        let mut next = cur.clone();
        let out = f(&mut next).map_err(bad)?;
        next.check().map_err(bad)?;
        if next != *cur {
            // Disk first (a failure changes nothing), then swap memory in
            // before the history push and engine publish, so a panic in
            // either cannot leave disk and engine on the new session while
            // memory still holds the old one.
            self.keep(&next).map_err(|e| (409, e))?;
            let old = std::mem::replace(&mut *cur, next);
            lock(&self.history).session_changed(&old, &cur);
            self.engine.update(&cur);
            if !arr_same(&old, &cur) {
                push_arr_from(self, &cur);
            }
            self.rev.fetch_add(1, Ordering::Relaxed);
        }
        Ok(out)
    }

    /// Tell the clip player what every track holds now. Undo/redo bypass
    /// `edit`, so they call this themselves after swapping the session in;
    /// set open (sets.rs `Host::apply`) should call it too.
    pub fn sync_clips(&self) {
        let s = self.session();
        for t in &s.tracks {
            push_clip_slots(self, &t.id);
        }
        push_arr_from(self, &s);
    }

    pub fn save_settings(&self, s: Settings) -> Result<Settings, String> {
        let s = s.sanitize();
        // One save at a time: two requests writing the same temporary file could leave it
        // half-written, and then the next start falls back to the defaults.
        let mut cur = lock(&self.settings);
        settings::save(&s)?;
        let old = std::mem::replace(&mut *cur, s.clone());
        drop(cur);
        crate::pool::set_enabled(s.parallel_mix);
        crate::fx::set_plugin_sleep_s(s.plugin_sleep_s);
        crate::fx::set_plugin_unload_off(s.plugin_unload_off);
        crate::fx::set_repeat_history_ms(s.beat_repeat_history_ms);
        crate::fx::set_looper_max_ms(s.looper_max_ms);
        crate::fx::set_tempo_bpm(s.tempo_bpm);
        crate::wasapi::set_latency_ms(s.latency_ms);
        crate::wasapi::set_exclusive(s.exclusive_mode);
        if old.asio_sample_rate != s.asio_sample_rate {
            crate::asio::set_wanted_rate(s.asio_sample_rate);
        }
        lock(&self.history).set_depth(s.undo_depth as usize);
        self.engine.set_cue(&s.cue_device);
        if s.cue_device.trim().is_empty() {
            self.engine.set_preview(None); // it plays nowhere else
        }
        self.engine.set_pdc(s.pdc_on);
        if old.autosave != s.autosave {
            applog::info("app", if s.autosave { "autosave on" } else { "autosave off: changes stay in memory until saved" });
            // Turning autosave back on writes what was waiting. The new
            // settings are already saved and live, so a failure here is a
            // warning in a successful reply, not a failed save.
            if s.autosave && self.session_unsaved() {
                if let Err(e) = self.save_session() {
                    applog::warn("app", format!("settings saved, but the changes waiting in memory couldn't be written yet: {e}"));
                }
            }
        }
        // Buffers and exclusive use are set when a device opens, so the mixer reopens them.
        if (old.latency_ms != s.latency_ms || old.exclusive_mode != s.exclusive_mode) && self.engine.is_running() {
            applog::info(
                "routing",
                format!("buffer {} ms, exclusive mode {}: restarting the mixer", s.latency_ms, if s.exclusive_mode { "on" } else { "off" }),
            );
            if let Err(e) = self.start_routing() {
                applog::warn("routing", format!("settings saved, but the mixer couldn't restart with the new buffers: {e}"));
            }
        }
        Ok(s)
    }
}

fn stamp() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Read the session, or make it from the old route file the first time. A
/// broken file is kept aside and its good parts carried over, so one bad edit
/// never stops the app opening. One that can't be read at all is left alone.
fn load_session() -> Session {
    use std::io::ErrorKind::{InvalidData, NotFound};
    let path = session::path();
    let routes = settings::routes_path().to_string_lossy().into_owned();
    let mut text = std::fs::read_to_string(&path);
    // A backup or virus scan holds a file only briefly, so look again first.
    for _ in 0..10 {
        match &text {
            Err(e) if !matches!(e.kind(), NotFound | InvalidData) => {
                std::thread::sleep(std::time::Duration::from_millis(200));
                text = std::fs::read_to_string(&path);
            }
            _ => break,
        }
    }
    if let Err(e) = &text {
        if !matches!(e.kind(), NotFound | InvalidData) {
            session::hold(&path);
            applog::warn("routing", format!("couldn't read {} ({e}); starting with an empty mixer in memory only, your file was not touched.", path.display()));
            return Session::default();
        }
    }
    let e = match session::load_or_migrate(&path, &routes) {
        Ok(s) => return s,
        Err(e) => e,
    };
    let aside = path.with_extension(format!("broken-{}.json", stamp()));
    if let Err(why) = std::fs::rename(&path, &aside) {
        session::hold(&path);
        applog::warn("routing", format!("{e}. It couldn't be moved aside ({why}), so it was left as it is and changes stay in memory."));
        return text.ok().and_then(|raw| session::salvage(&raw)).map(|(s, _)| s).unwrap_or_default();
    }
    if let Some((s, lost)) = text.ok().and_then(|raw| session::salvage(&raw)) {
        let gone = if lost.is_empty() { "nothing".to_string() } else { lost.join(", ") };
        applog::warn("routing", format!("{e}. Kept it as {} and carried on with the parts that work. Left out: {gone}.", aside.display()));
        if let Err(e) = session::save(&path, &s) {
            applog::warn("routing", e);
        }
        return s;
    }
    applog::warn("routing", format!("{e}. Kept it as {} and started again from the old routes.", aside.display()));
    session::load_or_migrate(&path, &routes).unwrap_or_default()
}

/// Read effects.json. A broken file is kept aside and the built-in setup used,
/// so one bad edit never stops the app from opening.
fn load_bank() -> Arc<Bank> {
    let path = settings::effects_path();
    // A file that cannot even be read (locked, denied) must never be renamed
    // aside or written over: start pathless, so edits stay in memory and the
    // owner's real file is untouched. Only a file that reads fine but does
    // not parse (or fails its checks) is kept aside and replaced.
    if let Err(e) = std::fs::read_to_string(&path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            applog::warn("effects", format!("couldn't read {} ({e}); starting from the built-in effects in memory only, your file was not touched.", path.display()));
            return Bank::new(fx::seed(), None);
        }
    }
    match Bank::load(path.clone()) {
        Ok(b) => b,
        Err(e) => {
            let aside = path.with_extension(format!("broken-{}.json", stamp()));
            let _ = std::fs::rename(&path, &aside);
            applog::warn("effects", format!("{e}. Kept it as {} and started from the built-in effects.", aside.display()));
            Bank::new(fx::seed(), Some(path))
        }
    }
}

// ---------------------------------------------------------------- http

pub fn bind(port: u16) -> Result<TcpListener, String> {
    match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => Ok(l),
        Err(first) => match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(l) => {
                let got = l.local_addr().map(|a| a.port()).unwrap_or(0);
                applog::warn("app", format!("port {port} was taken ({first}), so Etcher is serving on port {got} instead"));
                Ok(l)
            }
            Err(e) => Err(format!("cannot open a local port: {e}")),
        },
    }
}

/// How many connections may be open at once; past this the server answers
/// 503 instead of starting threads without limit.
const MAX_CONNS: usize = 32;
static CONNS: AtomicUsize = AtomicUsize::new(0);

/// One open connection's slot; dropping it frees the place again.
struct ConnGuard;

impl Drop for ConnGuard {
    fn drop(&mut self) {
        CONNS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Take a connection slot, or refuse the connection (503) when full.
fn take_conn(stream: &TcpStream) -> Option<ConnGuard> {
    loop {
        let n = CONNS.load(Ordering::SeqCst);
        if n >= MAX_CONNS {
            respond(stream, 503, "application/json", crate::sets::error_body("too many connections; try again in a moment").to_string().as_bytes());
            return None;
        }
        if CONNS.compare_exchange(n, n + 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            return Some(ConnGuard);
        }
    }
}

/// Serve forever on an already-bound listener.
pub fn listen(app: Arc<App>, listener: TcpListener) {
    if std::env::var_os("ETCHER_UI").is_some() {
        applog::warn("app", "ETCHER_UI is set, so the page is read from disk instead of the copy built into the app");
    }
    if app.shell || std::env::var_os("ETCHER_MIDI").is_some() {
        crate::midi::start(Arc::clone(&app));
    }
    if let Ok(a) = listener.local_addr() {
        app.port.store(a.port(), Ordering::SeqCst);
    }
    // Bind any cable that has no endpoint yet, once at startup. The devices
    // poll used to do this (rewriting cables.json) on every request.
    bind_unbound_cables(&app);
    {
        // Decode every clip once in the background, so the first press is instant.
        let app = Arc::clone(&app);
        let _ = std::thread::Builder::new().name("clips".into()).spawn(move || {
            for t in app.session().tracks {
                for c in t.clips.iter().flatten() {
                    if let Err(e) = app.clip_cache.get(&c.file) {
                        applog::warn("clips", format!("{}: {e}", c.name));
                    }
                }
            }
        });
    }
    let mut accept_errors = 0u64;
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                // A persistent accept failure would otherwise spin hot.
                accept_errors += 1;
                if accept_errors == 1 || accept_errors % 100 == 0 {
                    applog::warn("http", format!("accepting connections failed ({e}); waiting a moment"));
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        let Some(guard) = take_conn(&stream) else { continue };
        let app = Arc::clone(&app);
        let spawned = std::thread::Builder::new().name("http".into()).spawn(move || {
            let _guard = guard;
            let _ = handle(&app, stream);
        });
        if let Err(e) = spawned {
            applog::warn("http", format!("couldn't start a connection thread: {e}"));
        }
    }
}

/// The command line's `serve`: the same app page, opened in a browser.
pub fn serve(port: u16) -> Result<(), String> {
    let app = App::new(false);
    let listener = bind(port)?;
    let p = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    eprintln!("Etcher on http://127.0.0.1:{p}");
    // Like the tray app, so the command line and tools find this copy. (The
    // file is left behind when this process is killed; readers already fall
    // back to the usual port when it is unreadable.)
    let _ = std::fs::write(settings::port_path(), p.to_string());
    if lock(&app.settings).start_routing {
        if let Err(e) = app.start_routing() {
            eprintln!("routing did not start: {e}");
        }
    }
    listen(app, listener);
    Ok(())
}

struct Req {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Req {
    fn json(&self) -> Result<Value, String> {
        if self.body.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_slice(&self.body).map_err(|e| format!("bad request body: {e}"))
    }
}

const MAX_LINE: usize = 8 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// How big a request body one path may send. Sound files for the editor and
/// clips can be big, and the chain library carries every plug-in's saved
/// state, so those get more; everything else is small.
fn body_limit(path: &str) -> usize {
    if path.starts_with("/app/editor/") {
        crate::editor::MAX_WHOLE_BYTES as usize
    } else if path.starts_with("/app/clips/add") || path.starts_with("/app/arr/upload") {
        1 << 28
    } else if matches!(path, "/app/fx/chains" | "/app/graph" | "/app/graph/import-matrix") {
        16 << 20
    } else {
        1 << 20
    }
}

/// One line of at most `max` bytes, or None at end of stream, on an error,
/// or past the cap.
fn read_line_limited(r: &mut impl BufRead, max: usize) -> Option<String> {
    let mut line = String::new();
    let n = r.by_ref().take(max as u64 + 1).read_line(&mut line).ok()?;
    if n == 0 || line.len() > max {
        return None;
    }
    Some(line)
}

/// Parse a query string once, for every handler: `%xx` decoded and `+` read
/// as a space (the editor's `unescape`). A key with no `=` gets an empty
/// value; a repeated key keeps its last value. The one exception is the
/// vdev icon key, whose client double-encodes by design and is unescaped
/// again in its handler.
fn parse_query(q: &str) -> HashMap<String, String> {
    q.split('&')
        .filter(|kv| !kv.is_empty())
        .map(|kv| match kv.split_once('=') {
            Some((k, v)) => (crate::editor::unescape(k), crate::editor::unescape(v)),
            None => (crate::editor::unescape(kv), String::new()),
        })
        .collect()
}

fn read_req(stream: &TcpStream) -> Result<Req, (u16, String)> {
    let bad_req = |m: &str| (400, m.to_string());
    stream.set_read_timeout(Some(Duration::from_secs(5))).map_err(|e| (500, e.to_string()))?;
    let mut r = BufReader::new(stream);
    // Headers must finish inside this window however slowly they trickle.
    let head_deadline = std::time::Instant::now() + Duration::from_secs(10);
    let line = read_line_limited(&mut r, MAX_LINE).ok_or_else(|| bad_req("request line missing or too long"))?;
    let mut parts = line.split_whitespace();
    let method = parts.next().ok_or_else(|| bad_req("no method in the request line"))?.to_string();
    let target = parts.next().ok_or_else(|| bad_req("no page in the request line"))?.to_string();
    let mut headers = HashMap::new();
    let mut header_bytes = 0usize;
    loop {
        if std::time::Instant::now() > head_deadline {
            return Err((408, "the request headers took too long".into()));
        }
        let h = read_line_limited(&mut r, MAX_LINE).ok_or_else(|| bad_req("a header line is missing or too long"))?;
        header_bytes += h.len();
        if header_bytes > MAX_HEADER_BYTES {
            return Err(bad_req("headers too large"));
        }
        if h.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
        if headers.len() > 64 {
            return Err(bad_req("too many headers"));
        }
    }
    if headers.contains_key("transfer-encoding") {
        return Err((411, "chunked bodies aren't supported; send the body with a Content-Length".into()));
    }
    let (path, q) = target.split_once('?').unwrap_or((target.as_str(), ""));
    let len: usize = match headers.get("content-length") {
        Some(v) => v.parse().map_err(|_| bad_req("Content-Length isn't a number"))?,
        None => 0,
    };
    let limit = body_limit(path);
    if len > limit {
        return Err((413, format!("the body is too large (over {} bytes for this page)", limit)));
    }
    if len > 1 << 20 {
        stream.set_read_timeout(Some(Duration::from_secs(60))).map_err(|e| (500, e.to_string()))?;
    }
    // Grow the body as bytes actually arrive, inside an overall deadline,
    // instead of preallocating the declared length up front.
    let body_deadline = std::time::Instant::now() + if limit > 1 << 20 { Duration::from_secs(120) } else { Duration::from_secs(15) };
    let mut body: Vec<u8> = Vec::with_capacity(len.min(64 * 1024));
    let mut left = len;
    let mut chunk = [0u8; 8192];
    while left > 0 {
        if std::time::Instant::now() > body_deadline {
            return Err((408, "the request body took too long".into()));
        }
        let want = left.min(chunk.len());
        match r.read(&mut chunk[..want]) {
            Ok(0) => return Err(bad_req("the body ended before Content-Length")),
            Ok(n) => {
                body.extend_from_slice(&chunk[..n]);
                left -= n;
            }
            Err(e) => return Err((400, format!("reading the body failed: {e}"))),
        }
    }
    Ok(Req { method, path: path.to_string(), query: parse_query(q), headers, body })
}

fn respond(mut s: &TcpStream, code: u16, ctype: &str, body: &[u8]) {
    // A client that never reads must not pin this thread in write_all.
    let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
}

fn handle(app: &App, stream: TcpStream) -> Option<()> {
    let req = match read_req(&stream) {
        Ok(r) => r,
        Err((code, msg)) => {
            respond(&stream, code, "application/json", crate::sets::error_body(&msg).to_string().as_bytes());
            return Some(());
        }
    };
    let port = app.port.load(Ordering::SeqCst);
    let host = req.headers.get("host").map(String::as_str).unwrap_or("");
    let host_ok = host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}");
    if !host_ok {
        respond(&stream, 403, "application/json", crate::sets::error_body("wrong host").to_string().as_bytes());
        return Some(());
    }
    // Non-GETs always need the header. JSON GETs under /app/ need it too,
    // except the meters stream (EventSource cannot send headers) and the
    // vdev icon (a plain image fetch).
    let needs_header = req.method != "GET"
        || (req.path.starts_with("/app/") && req.path != "/app/meters" && req.path != "/app/vdev/icon");
    if needs_header && req.headers.get("x-etcher").map(String::as_str) != Some("1") {
        respond(&stream, 403, "application/json", crate::sets::error_body("missing X-Etcher header").to_string().as_bytes());
        return Some(());
    }
    if req.method == "GET" && (req.path == "/" || req.path == "/index.html") {
        let page = std::env::var("ETCHER_UI")
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_else(|| PAGE.to_string());
        respond(&stream, 200, "text/html; charset=utf-8", page.as_bytes());
        return Some(());
    }
    if req.method == "GET" && req.path == "/editor.js" {
        let js = std::env::var("ETCHER_UI")
            .ok()
            .and_then(|p| std::fs::read_to_string(std::path::Path::new(&p).with_file_name("editor.js")).ok())
            .unwrap_or_else(|| include_str!("../ui/editor.js").to_string());
        respond(&stream, 200, "application/javascript; charset=utf-8", js.as_bytes());
        return Some(());
    }
    // The page's style and code files (ui/css, ui/js). With ETCHER_UI set, the working copy beside it.
    if req.method == "GET" {
        if let Some((path, ctype, body)) = UI_FILES.iter().find(|f| f.0 == req.path) {
            let disk = std::env::var("ETCHER_UI").ok().and_then(|p| {
                let base = std::path::Path::new(&p).parent()?.to_path_buf();
                std::fs::read_to_string(base.join(path.trim_start_matches('/'))).ok()
            });
            respond(&stream, 200, ctype, disk.as_deref().unwrap_or(body).as_bytes());
            return Some(());
        }
    }
    if req.method == "GET" && req.path == "/app/vdev/icon" {
        // The page double-encodes this key by design ("mmres%253A3004"):
        // read_req already undid one layer, so undo the second here.
        let key = req.query.get("i").map(|v| crate::editor::unescape(v)).unwrap_or_default();
        match crate::vdev::api_icon(&key) {
            Ok(b) => respond(&stream, 200, "image/x-icon", &b),
            Err((code, msg)) => respond(&stream, code, "text/plain", msg.as_bytes()),
        }
        return Some(());
    }
    if req.method == "GET" && req.path == "/app/meters" {
        meters(app, stream);
        return Some(());
    }
    if req.path.starts_with("/app/editor/") {
        match crate::editor::route(app.bank(), &req.method, &req.path, &req.query, &req.body) {
            Ok(Reply::Bytes(ctype, b)) => respond(&stream, 200, ctype, &b),
            Ok(Reply::Json(v)) => respond(&stream, 200, "application/json", v.to_string().as_bytes()),
            Err((code, msg)) => respond(&stream, code, "application/json", json!({ "error": msg }).to_string().as_bytes()),
        }
        return Some(());
    }
    let (code, body) = match route(app, &req) {
        Ok(v) => (200, v),
        Err((code, msg)) => (code, crate::sets::error_body(&msg)),
    };
    respond(&stream, code, "application/json", body.to_string().as_bytes());
    Some(())
}

type Out = Result<Value, (u16, String)>;

fn bad(m: impl Into<String>) -> (u16, String) {
    (400, m.into())
}

/// A window command: 409 when no window is set (command-line serve mode),
/// instead of a successful no-op.
fn window_reply(app: &App, cmd: WindowCmd) -> Out {
    if app.window(cmd) {
        Ok(json!({ "ok": true }))
    } else {
        Err((409, "no window is open".into()))
    }
}

/// True when `v` is an object holding at least one of `keys`. Whole-object
/// posts (session, settings, the MIDI list, the routing graph) must carry
/// a marker key: every field of those structs defaults, so `{}` would
/// otherwise deserialize cleanly and wipe the real thing.
fn has_any_key(v: &Value, keys: &[&str]) -> bool {
    v.as_object().is_some_and(|o| keys.iter().any(|k| o.contains_key(*k)))
}

/// True when `v` is an object carrying every one of `keys`. A whole session
/// or graph missing a field would deserialize with that field defaulted —
/// an empty master, say — so the posts that replace everything need all of
/// their fields present, not just one (explicit empty lists still count).
fn has_all_keys(v: &Value, keys: &[&str]) -> bool {
    v.as_object().is_some_and(|o| keys.iter().all(|k| o.contains_key(*k)))
}

/// An optional text field: absent or null is None, words are Some, anything
/// else is a bad request instead of silently becoming "".
fn opt_str(b: &Value, key: &str) -> Result<Option<String>, (u16, String)> {
    match &b[key] {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(bad(format!("{key} must be words"))),
    }
}

/// The volume/muted pair of a mixer-level post. A field present with the
/// wrong type is a bad request; neither field at all is too, instead of a
/// silent no-op success.
fn opt_num_bool(b: &Value) -> Result<(Option<f32>, Option<bool>), (u16, String)> {
    let volume = match b.get("volume") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_f64().ok_or_else(|| bad("volume must be a number"))? as f32),
    };
    let muted = match b.get("muted") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_bool().ok_or_else(|| bad("muted must be true or false"))?),
    };
    if volume.is_none() && muted.is_none() {
        return Err(bad("say volume or muted"));
    }
    Ok((volume, muted))
}

/// A client sequence number is fresh when it is past the last one applied
/// for this strip. Numbers start anywhere; only order matters.
fn seq_fresh(map: &HashMap<String, u64>, key: &str, seq: u64) -> bool {
    seq > map.get(key).copied().unwrap_or(0)
}

/// Settings from the current ones with `patch` laid over them, so a
/// one-field update changes that field instead of resetting the rest to
/// factory defaults. The page sends the whole object, which lays every
/// field over itself and comes out unchanged.
fn merge_settings(old: &Settings, patch: Value) -> Result<Settings, String> {
    let patch_obj = patch.as_object().ok_or("send the settings as an object")?;
    let mut base = serde_json::to_value(old).map_err(|e| e.to_string())?;
    let recognised = patch_obj.keys().filter(|k| base.get(k.as_str()).is_some()).count();
    if recognised == 0 {
        return Err("no settings were sent".into());
    }
    if let Some(base_obj) = base.as_object_mut() {
        for (k, v) in patch_obj {
            base_obj.insert(k.clone(), v.clone());
        }
    }
    settings::from_value_strict(base).map_err(|e| format!("settings: {e}"))
}

/// Run one API call from inside the app (the MIDI listener uses this), as if
/// the page had posted it.
pub fn call(app: &App, path: &str, body: Value) -> Result<Value, String> {
    let req = Req { method: "POST".into(), path: path.into(), query: HashMap::new(), headers: HashMap::new(), body: body.to_string().into_bytes() };
    route(app, &req).map_err(|(_, m)| m)
}


/// Every (method, path) the API answers, for the 405 reply on a known page
/// called with the wrong method.
const PATH_METHODS: &[(&str, &str)] = &[
    ("GET", "/app/state"),
    ("GET", "/app/session"), ("POST", "/app/session"),
    ("POST", "/app/session/save"),
    ("GET", "/app/graph"), ("PUT", "/app/graph"),
    ("POST", "/app/graph/point"),
    ("POST", "/app/graph/import-matrix"),
    ("POST", "/app/session/set"),
    ("POST", "/app/patch/set"),
    ("POST", "/app/session/add"),
    ("POST", "/app/session/group"),
    ("POST", "/app/session/ungroup"),
    ("POST", "/app/session/remove"),
    ("POST", "/app/session/move"),
    ("POST", "/app/session/duplicate"),
    ("POST", "/app/record"),
    ("POST", "/app/clips/add"),
    ("POST", "/app/clips/set"),
    ("POST", "/app/clips/remove"),
    ("POST", "/app/clips/move"),
    ("GET", "/app/clips/live"),
    ("GET", "/app/clips/wave"),
    ("POST", "/app/clips/press"),
    ("POST", "/app/clips/release"),
    ("POST", "/app/clips/stop"),
    ("POST", "/app/clips/scene"),
    ("POST", "/app/clips/scene/set"),
    ("POST", "/app/clips/scene/insert"),
    ("POST", "/app/clips/scene/duplicate"),
    ("POST", "/app/clips/scene/remove"),
    ("GET", "/app/arr/live"),
    ("GET", "/app/arr/wave"),
    ("POST", "/app/arr/set"),
    ("POST", "/app/arr/auto"),
    ("POST", "/app/arr/loop"),
    ("POST", "/app/arr/transport"),
    ("POST", "/app/arr/upload"),
    ("GET", "/app/routes"),
    ("POST", "/app/routes/enable"),
    ("POST", "/app/routing/start"),
    ("POST", "/app/engine/restart"),
    ("POST", "/app/undo"),
    ("POST", "/app/redo"),
    ("GET", "/app/undo/history"),
    ("POST", "/app/routing/stop"),
    ("GET", "/app/editor/files"),
    ("GET", "/app/editor/audio"),
    ("POST", "/app/editor/save"),
    ("POST", "/app/editor/render"),
    ("POST", "/app/editor/rename"),
    ("POST", "/app/editor/delete"),
    ("POST", "/app/editor/open"),
    ("POST", "/app/editor/import"),
    ("GET", "/app/mixer"),
    ("POST", "/app/mixer/app"),
    ("POST", "/app/mixer/device"),
    ("POST", "/app/mic"),
    ("GET", "/app/devices"),
    ("GET", "/app/cables"),
    ("POST", "/app/cables/bind"),
    ("GET", "/app/apps"),
    ("GET", "/app/sets"),
    ("POST", "/app/sets/save"),
    ("POST", "/app/sets/save_as"),
    ("POST", "/app/sets/open"),
    ("POST", "/app/sets/revert"),
    ("POST", "/app/sets/new"),
    ("POST", "/app/sets/default"),
    ("POST", "/app/sets/save_default"),
    ("POST", "/app/sets/default/clear"),
    ("GET", "/app/fx"),
    ("POST", "/app/fx/chains"),
    ("POST", "/app/fx/effect"),
    ("POST", "/app/fx/bypass"),
    ("POST", "/app/fx/mute"),
    ("POST", "/app/fx/preset/apply"),
    ("POST", "/app/fx/preset/save"),
    ("GET", "/app/plugins"),
    ("POST", "/app/plugins/rescan"),
    ("POST", "/app/plugins/open"),
    ("POST", "/app/plugins/effect"),
    ("POST", "/app/preview/set"),
    ("POST", "/app/preview/clear"),
    ("GET", "/app/preview/state"),
    ("GET", "/app/vdev"),
    ("POST", "/app/vdev/attach"),
    ("POST", "/app/vdev/detach"),
    ("POST", "/app/vdev/rename"),
    ("POST", "/app/vdev/edit"),
    ("POST", "/app/vdev/tidy"),
    ("GET", "/app/health"),
    ("GET", "/app/log"),
    ("POST", "/app/log/clear"),
    ("GET", "/app/settings"), ("POST", "/app/settings"),
    ("POST", "/app/window/show"),
    ("POST", "/app/window/hide"),
    ("POST", "/app/window/quit"),
    ("POST", "/app/window/page"),
    ("POST", "/app/open"),
    ("GET", "/app/midi"), ("POST", "/app/midi"),
    ("GET", "/app/midi/ports"),
    ("GET", "/app/midi/learn"),
    ("POST", "/app/midi/test"),
];

fn route(app: &App, req: &Req) -> Out {
    let body = || req.json().map_err(bad);
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/app/state") => Ok(state(app)),
        ("GET", "/app/session") => Ok(session_view(app)),
        ("POST", "/app/session") => {
            let b = body()?;
            if !has_all_keys(&b, &["tracks", "master"]) {
                return Err(bad("send the whole mixer session (it needs tracks and master)"));
            }
            let s: Session = serde_json::from_value(b).map_err(|e| bad(format!("session: {e}")))?;
            app.edit(|cur| {
                *cur = s;
                Ok(())
            })?;
            applog::info("routing", "mixer session saved");
            Ok(session_view(app))
        }
        ("POST", "/app/session/save") => {
            let p = app.save_session().map_err(|e| (409, e))?;
            applog::info("routing", "mixer session saved by hand");
            Ok(json!({ "saved": true, "file": p.to_string_lossy(), "session_unsaved": false }))
        }
        ("GET", "/app/graph") => Ok(graph_view(app)),
        ("PUT", "/app/graph") => graph_put(app, body()?),
        ("POST", "/app/graph/point") => graph_point(app, body()?),
        ("POST", "/app/graph/import-matrix") => graph_import(app, &req.body),
        ("POST", "/app/session/set") => session_set(app, body()?),
        ("POST", "/app/patch/set") => patch_set(app, body()?),
        ("POST", "/app/session/add") => session_add(app, body()?),
        ("POST", "/app/session/group") => session_group(app, body()?),
        ("POST", "/app/session/ungroup") => session_ungroup(app, body()?),
        ("POST", "/app/session/remove") => session_remove(app, body()?),
        ("POST", "/app/session/move") => session_move(app, body()?),
        ("POST", "/app/session/duplicate") => session_duplicate(app, body()?),
        ("POST", "/app/record") => record(app, body()?),
        ("POST", "/app/clips/add") => clip_add(app, req),
        ("POST", "/app/clips/set") => clip_set(app, body()?),
        ("POST", "/app/clips/remove") => clip_remove(app, body()?),
        ("POST", "/app/clips/move") => clip_move(app, body()?),
        ("GET", "/app/clips/live") => Ok(clips_live(app)),
        ("GET", "/app/clips/wave") => clip_wave(app, req),
        ("POST", "/app/clips/press") => clip_press(app, body()?, true),
        ("POST", "/app/clips/release") => clip_press(app, body()?, false),
        ("POST", "/app/clips/stop") => clip_stop(app, body()?),
        ("POST", "/app/clips/scene") => clip_scene(app, body()?),
        ("GET", "/app/arr/live") => Ok(arr_live(app)),
        ("GET", "/app/arr/wave") => arr_wave(app, req),
        ("POST", "/app/arr/set") => arr_set(app, body()?),
        ("POST", "/app/arr/auto") => arr_auto(app, body()?),
        ("POST", "/app/arr/loop") => arr_loop(app, body()?),
        ("POST", "/app/arr/transport") => arr_transport(app, body()?),
        ("POST", "/app/arr/upload") => arr_upload(app, req),
        ("POST", "/app/clips/scene/set") => scene_set(app, body()?),
        ("POST", "/app/clips/scene/insert") => scene_rows(app, body()?, SceneOp::Insert),
        ("POST", "/app/clips/scene/duplicate") => scene_rows(app, body()?, SceneOp::Duplicate),
        ("POST", "/app/clips/scene/remove") => scene_rows(app, body()?, SceneOp::Remove),
        ("GET", "/app/routes") => Ok(routes(app)),
        ("POST", "/app/routes/enable") => route_enable(app, body()?),
        ("POST", "/app/routing/start") => {
            app.start_routing().map_err(|e| (409, e))?;
            Ok(state(app))
        }
        ("POST", "/app/engine/restart") => {
            app.restart_routing().map_err(|e| (409, e))?;
            Ok(state(app))
        }
        ("POST", "/app/undo") => app.undo(false),
        ("POST", "/app/redo") => app.undo(true),
        ("GET", "/app/undo/history") => {
            let h = lock(&app.history);
            let (back, ahead) = h.labels();
            let (back_count, ahead_count) = h.counts();
            Ok(json!({ "back": back, "ahead": ahead, "back_count": back_count, "ahead_count": ahead_count, "bytes": h.bytes() }))
        }
        ("POST", "/app/routing/stop") => {
            app.stop_routing();
            Ok(state(app))
        }
        ("GET", "/app/editor/files") => editor_json(app, req),
        ("GET", "/app/editor/audio") => editor_json(app, req),
        ("POST", "/app/editor/save") => editor_json(app, req),
        ("POST", "/app/editor/render") => editor_json(app, req),
        ("POST", "/app/editor/rename") => editor_json(app, req),
        ("POST", "/app/editor/delete") => editor_json(app, req),
        ("POST", "/app/editor/open") => editor_json(app, req),
        ("POST", "/app/editor/import") => editor_json(app, req),
        ("GET", "/app/mixer") => mixer::snapshot().map(|s| json!(s)).map_err(|e| (503, e)),
        ("POST", "/app/mixer/app") => {
            let b = body()?;
            let dev = b["device"].as_str().ok_or_else(|| bad("device missing"))?;
            let key = b["key"].as_str().ok_or_else(|| bad("app missing"))?;
            let (volume, muted) = opt_num_bool(&b)?;
            mixer::set_app(dev, key, volume, muted).map_err(|e| (409, e))?;
            Ok(json!({ "ok": true }))
        }
        ("POST", "/app/mixer/device") => {
            let b = body()?;
            let dev = b["device"].as_str().ok_or_else(|| bad("device missing"))?;
            let (volume, muted) = opt_num_bool(&b)?;
            mixer::set_device(dev, volume, muted).map_err(|e| (409, e))?;
            Ok(json!({ "ok": true }))
        }
        ("POST", "/app/mic") => {
            let m = body()?["muted"].as_bool().ok_or_else(|| bad("muted missing"))?;
            mixer::set_mic_muted(m).map_err(|e| (409, e))?;
            Ok(json!({ "muted": m }))
        }
        ("GET", "/app/devices") => Ok(devices(app)),
        ("GET", "/app/cables") => Ok(json!({ "cables": lock(&app.cables).list })),
        ("POST", "/app/cables/bind") => {
            let b = body()?;
            let id = b["id"].as_str().unwrap_or_default().to_string();
            let device = b["device"].as_str().unwrap_or_default().to_string();
            let seen = scanned_seen();
            let said = {
                let mut cables = lock(&app.cables);
                cables.bind(&id, &device).map_err(bad)?;
                let name = cables.get(&id).map(|c| c.name.clone()).unwrap_or_default();
                // Binding is also when still-unbound cables get filled in.
                if let Some(seen) = &seen {
                    cables.prefer_etcher(seen);
                    if cables.list.iter().any(|c| c.bound.is_empty()) {
                        cables.auto_bind(seen);
                    }
                }
                cables.save(&settings::dir().join("cables.json")).map_err(|e| (409, e))?;
                format!("{name} now works through {device}")
            };
            applog::info("cables", said);
            Ok(json!({ "cables": lock(&app.cables).list }))
        }
        ("GET", "/app/apps") => Ok(apps()),
        ("GET", "/app/sets") => crate::sets::view(app),
        ("POST", "/app/sets/save") => crate::sets::save(app, body()?),
        ("POST", "/app/sets/save_as") => crate::sets::save_as(app, body()?),
        ("POST", "/app/sets/open") => crate::sets::open(app, body()?),
        ("POST", "/app/sets/revert") => crate::sets::revert(app),
        ("POST", "/app/sets/new") => crate::sets::new_set(app),
        ("POST", "/app/sets/default") | ("POST", "/app/sets/save_default") => crate::sets::set_default(app),
        ("POST", "/app/sets/default/clear") => crate::sets::clear_default(app),
        ("GET", "/app/fx") => {
            if req.query.get("brief").is_some_and(|v| v == "1") {
                Ok(deck_fx_view(app))
            } else {
                // A device about to be saved as a file: open plug-in windows are read first.
                if req.query.get("whole").is_some_and(|v| v == "1") {
                    crate::vst3::live::capture_open_editors(app.bank()).map_err(|e| (409, e))?;
                }
                Ok(fx_view(app))
            }
        }
        ("POST", "/app/fx/chains") => fx_chains(app, body()?),
        ("POST", "/app/fx/effect") => fx_effect(app, body()?),
        ("POST", "/app/fx/bypass") => fx_flag(app, body()?, true),
        ("POST", "/app/fx/mute") => fx_flag(app, body()?, false),
        ("POST", "/app/fx/preset/apply") => preset_apply(app, body()?),
        ("POST", "/app/fx/preset/save") => preset_save(app, body()?),
        ("GET", "/app/plugins") => Ok(crate::vst3::live::overview()),
        ("POST", "/app/plugins/rescan") => {
            let b = req.json().map_err(bad)?;
            let full = match &b["full"] {
                Value::Null => false,
                Value::Bool(v) => *v,
                _ => return Err(bad("full must be true or false")),
            };
            crate::vst3::live::rescan(full).map_err(|e| (409, e))
        }
        ("POST", "/app/plugins/open") => {
            let b = body()?;
            let (chain, path) = plugin_step(&b)?;
            if chain == fx::PREVIEW {
                return preview_open(app);
            }
            let id = b.get("id").map(|v| v.as_str().filter(|s| !s.is_empty()).ok_or_else(|| bad("invalid plug-in ID"))).transpose()?;
            crate::vst3::live::open_editor(app.bank(), &chain, &path, id).map_err(|e| (409, e))
        }
        ("POST", "/app/plugins/effect") => {
            let b = body()?;
            let (chain, path) = plugin_step(&b)?;
            let on = b["on"].as_bool().ok_or_else(|| bad("on missing (true or false)"))?;
            crate::vst3::live::set_on(app.bank(), &chain, &path, on).map_err(|e| (409, e))
        }
        ("POST", "/app/preview/set") => preview_set(app, body()?),
        ("POST", "/app/preview/clear") => {
            app.engine.set_preview(None);
            Ok(json!({"ok": true}))
        }
        ("GET", "/app/preview/state") => Ok(preview_state(app)),
        ("GET", "/app/vdev") => crate::vdev::api_view(),
        ("POST", "/app/vdev/attach") => {
            let s = app.session();
            crate::vdev::api_attach(body()?, |id| s.tracks.iter().find(|t| t.id == id).map(|t| t.name.clone()).or_else(|| s.returns.iter().find(|r| r.id == id).map(|r| r.name.clone())))
        }
        ("POST", "/app/vdev/detach") => crate::vdev::api_detach(body()?),
        ("POST", "/app/vdev/rename") => crate::vdev::api_rename(body()?),
        ("POST", "/app/vdev/edit") => crate::vdev::api_edit(body()?),
        ("POST", "/app/vdev/tidy") => {
            let s = app.session();
            let live: Vec<String> =
                s.tracks.iter().map(|t| t.id.clone()).chain(s.returns.iter().map(|r| r.id.clone())).collect();
            crate::vdev::api_tidy(&live)
        }
        ("GET", "/app/health") => Ok(health(app)),
        ("GET", "/app/log") => {
            let after = req.query.get("after").and_then(|v| v.parse().ok()).unwrap_or(0);
            Ok(json!({
                "entries": applog::since(after),
                "next": applog::high_water(),
                "dropped": applog::dropped(),
                "epoch": applog::epoch(),
            }))
        }
        ("POST", "/app/log/clear") => {
            applog::clear();
            Ok(json!({ "ok": true }))
        }
        ("GET", "/app/settings") => Ok(settings_json(app)),
        ("POST", "/app/settings") => save_settings(app, body()?),
        ("POST", "/app/window/show") => window_reply(app, WindowCmd::Show),
        ("POST", "/app/window/hide") => window_reply(app, WindowCmd::Hide),
        ("POST", "/app/window/quit") => window_reply(app, WindowCmd::Quit),
        ("POST", "/app/window/page") => {
            let b = body()?;
            let page = page_name(b["page"].as_str().unwrap_or(""));
            if !PAGES.contains(&page) {
                return Err(bad(format!("pages are {}", PAGES.join(", "))));
            }
            window_reply(app, WindowCmd::Page(page.to_string()))
        }
        ("POST", "/app/open") => open(app, body()?),
        ("GET", "/app/midi") => Ok(crate::midi::view(app)),
        // The MIDI inputs a MIDI track can listen to, for its "MIDI From" picker.
        ("GET", "/app/midi/ports") => Ok(json!({ "ports": crate::midi::in_names() })),
        ("POST", "/app/midi") => {
            let b = body()?;
            if !has_any_key(&b, &["map"]) {
                return Err(bad("send the button list with its map"));
            }
            let cfg: crate::midi::MidiCfg = serde_json::from_value(b).map_err(|e| bad(format!("buttons: {e}")))?;
            crate::midi::save(&cfg).map_err(bad)?;
            applog::info("midi", format!("button list saved, {} buttons", cfg.map.len()));
            Ok(crate::midi::view(app))
        }
        ("GET", "/app/midi/learn") => Ok(json!({ "last": crate::midi::last_press() })),
        ("POST", "/app/midi/test") => {
            let b = body()?;
            let ch = b["channel"].as_u64().filter(|c| (1..=16).contains(c)).ok_or_else(|| bad("channel 1 to 16"))? as u8;
            let (note, n) = match (b["note"].as_u64(), b["cc"].as_u64()) {
                (Some(n), _) => (true, n),
                (None, Some(c)) => (false, c),
                _ => return Err(bad("say a note or a cc")),
            };
            let n = u8::try_from(n).ok().filter(|n| *n < 128).ok_or_else(|| bad("numbers run 0 to 127"))?;
            let did = crate::midi::on_press(app, ch, note, n).map_err(|e| (409, e))?;
            let mut v = crate::midi::view(app);
            v["did"] = json!(did);
            Ok(v)
        }
        _ => {
            let allowed: Vec<&str> = PATH_METHODS.iter().filter(|(_, p)| *p == req.path).map(|(m, _)| *m).collect();
            if allowed.is_empty() {
                Err((404, format!("no such page: {}", req.path)))
            } else {
                Err((405, format!("{} only takes {} (not {})", req.path, allowed.join(" or "), req.method)))
            }
        }
    }
}

/// The editor's calls made from inside the app. By design, sound coming
/// back through here is a size only (`{"bytes": n}`), since only the page
/// plays it; the HTTP path in `handle()` returns the real bytes.
fn editor_json(app: &App, req: &Req) -> Out {
    match crate::editor::route(app.bank(), &req.method, &req.path, &req.query, &req.body)? {
        Reply::Json(v) => Ok(v),
        Reply::Bytes(_, b) => Ok(json!({ "bytes": b.len() })),
    }
}

// ---------------------------------------------------------------- the session

/// "3 Audio" or "3 MIDI", the name a new empty track gets.
fn is_starter_name(n: &str) -> bool {
    [" Audio", " MIDI"].iter().any(|s| n.strip_suffix(s).is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())))
}

fn source_name(f: &SourceSpec) -> String {
    match f {
        SourceSpec::Process { process } => procs::friendly(process),
        SourceSpec::Device { device } => router::short(device),
    }
}

/// Where a strip plays, in words.
fn dest_name(s: &Session, to: &str) -> String {
    match to.trim() {
        "master" => match s.master.to.trim() {
            "" => "Main (plays nowhere)".into(),
            m => format!("Main ({})", router::short(m)),
        },
        "none" | "" => "Sends only".into(),
        t => router::short(t.strip_prefix("device:").unwrap_or(t)),
    }
}

fn state(app: &App) -> Value {
    let st = app.engine.status();
    let s = app.session();
    let bank = app.bank();
    let file = bank.snapshot();
    let count = |want: &str| st.live.strips.iter().filter(|l| l.state == want).count();
    json!({
        "version": VERSION,
        "shell": app.shell,
        "routing": {
            "running": st.running,
            "since_s": st.since_s,
            "error": st.error,
            "routes": s.tracks.len(),
            "returns": s.returns.len(),
            "enabled": s.tracks.iter().filter(|t| !t.mute && (t.from.is_some() || t.is_midi())).count(),
            "live": count("live"),
            "waiting": count("waiting"),
            "recording": app.engine.recording(),
        },
        "fx": {
            "bypass": bank.bypass.load(Ordering::Relaxed),
            "muted": bank.muted.load(Ordering::Relaxed),
            "active": file.active,
            "chains": file.chains.len(),
        },
        "midi": crate::midi::status(),
    })
}

/// The meters, pushed to the page about 30 times a second on one open line, so
/// they move smoothly without reloading the whole mixer. Each message also
/// carries `sig`, which changes whenever anything else on screen would, so the
/// page reloads the full session only then.
fn meters(app: &App, mut s: TcpStream) {
    let head = "HTTP/1.1 200 OK
Content-Type: text/event-stream
Cache-Control: no-store
X-Content-Type-Options: nosniff
Connection: close

";
    // A reader that stops reading must end this loop, not pin it in a write.
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    if s.write_all(head.as_bytes()).is_err() {
        return;
    }
    let _ = s.set_nodelay(true);
    let started = std::time::Instant::now();
    let mut last_sig = 0u64;
    let mut quiet = 0u32;
    // The page opens a new line on its own, so no line lives forever.
    while started.elapsed() < Duration::from_secs(600) {
        let (msg, sig, running) = meters_msg(app);
        // While the mixer is off nothing moves: say so a few times a second only.
        quiet = if running || sig != last_sig { 0 } else { quiet + 1 };
        if quiet % 8 == 0 && s.write_all(format!("data: {msg}

").as_bytes()).is_err() {
            return;
        }
        last_sig = sig;
        std::thread::sleep(Duration::from_millis(33));
    }
}

/// FNV-1a, whose result is ours to keep: `DefaultHasher`'s algorithm is not
/// guaranteed stable, and these signatures are compared across threads and
/// (for the graph) against values a caller saved from an earlier reply.
struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl std::hash::Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

fn meters_msg(app: &App) -> (String, u64, bool) {
    use std::hash::{Hash, Hasher};
    let st = app.engine.status();
    let recording = app.engine.recording();
    let mut h = Fnv::new();
    (st.running, &st.error, recording, app.rev.load(Ordering::Relaxed)).hash(&mut h);
    (st.live.rate, &st.live.clock).hash(&mut h);
    for p in &st.live.ports {
        (&p.name, p.state, &p.detail).hash(&mut h);
    }
    let mut strips = Vec::with_capacity(st.live.strips.len());
    for x in &st.live.strips {
        // Recording time ticks every block, so only "recording or not" counts as a change;
        // the once-a-second reload keeps the clock on screen moving.
        (&x.id, x.state, &x.detail, x.rec.is_some(), x.clip.as_ref().map(|c| c.slot)).hash(&mut h);
        let gr = x.fx.as_ref().map(|f| f.reduction.iter().cloned().fold(0f32, f32::max)).unwrap_or(0.0);
        let slot = x.clip.as_ref().map(|c| c.slot as i64).unwrap_or(-1);
        let frac = x.clip.as_ref().filter(|c| c.len > 0.0).map(|c| (c.pos / c.len).clamp(0.0, 1.0)).unwrap_or(0.0);
        let r3 = |v: f32| (v * 1000.0).round() / 1000.0;
        // Second to last: the strip's share of one block's real time, for the
        // effort bars. Not hashed into `sig`: it moves every block, and a
        // moving meter is not a change on screen.
        strips.push(json!([x.id, r3(x.peak[0]), r3(x.peak[1]), (gr * 10.0).round() / 10.0, slot, (frac * 1000.0).round() / 1000.0, r3(x.perf), (x.loud * 10.0).round() / 10.0]));
    }
    let sig = h.finish();
    let msg = json!({ "running": st.running, "sig": sig.to_string(), "fx_rev": app.bank().version(), "strips": strips, "screens": crate::fx::screens::read(), "moves": crate::fx::screens::moves() }).to_string();
    (msg, sig, st.running)
}

fn session_view(app: &App) -> Value {
    let s = app.session();
    let st = app.engine.status();
    let names: serde_json::Map<String, Value> =
        s.tracks.iter().filter_map(|t| t.from.as_ref().map(|f| (t.id.clone(), json!(source_name(f))))).collect();
    json!({
        "session": s,
        // Goes up on every saved change, so a caller (the Stream Deck plugin)
        // can tell its copy is stale without comparing the whole session.
        "rev": app.rev.load(Ordering::Relaxed),
        "names": names,
        "running": st.running,
        "since_s": st.since_s,
        "error": st.error,
        "recording": app.engine.recording(),
        "live": &*st.live,
        "file": session::path().to_string_lossy(),
        "rec_dir": session::recordings_dir().to_string_lossy(),
        "chains": app.bank().snapshot().chains.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
    })
}

// ---------------------------------------------------------------- clips

/// A tiny page for pollers (the Stream Deck plugin): the saved-change counter
/// plus which slot plays on each track. Starting or stopping a clip changes
/// `play` without moving `rev`, so one small read tells a caller whether the
/// full session is worth fetching again.
fn clips_live(app: &App) -> Value {
    json!({
        "rev": app.rev.load(Ordering::Relaxed),
        "play": play_sig(&app.engine.status().live.strips),
    })
}

fn play_sig(strips: &[crate::session::StripLive]) -> String {
    strips.iter().filter_map(|l| l.clip.as_ref().map(|c| format!("{}:{}", l.id, c.slot))).collect::<Vec<_>>().join(",")
}

/// The track a request names, by id or name.
fn clip_track(s: &Session, b: &Value) -> Result<String, (u16, String)> {
    let who = b["track"].as_str().or(b["strip"].as_str()).ok_or_else(|| bad("say which track"))?;
    let id = s.resolve(who).ok_or_else(|| bad(format!("no track called \"{who}\"")))?;
    if !s.tracks.iter().any(|t| t.id == id) {
        return Err(bad("clips go on tracks, not returns or the master"));
    }
    Ok(id)
}

fn clip_slot(b: &Value, key: &str) -> Result<usize, (u16, String)> {
    let n = b[key].as_u64().ok_or_else(|| bad("say which slot (0 is the top one)"))? as usize;
    if n >= crate::clips::MAX_SLOTS {
        return Err(bad(format!("slots go from 0 to {}", crate::clips::MAX_SLOTS - 1)));
    }
    Ok(n)
}

fn put_clip(t: &mut Track, slot: usize, c: Option<crate::clips::Clip>) {
    if t.clips.len() <= slot {
        t.clips.resize(slot + 1, None);
    }
    t.clips[slot] = c;
    while matches!(t.clips.last(), Some(None)) {
        t.clips.pop();
    }
}

/// Tell the player what each slot on a track holds now, decoded sounds
/// included, so a finished clip can launch the one below or above it and a
/// launched clip carries its own follow settings. A clip whose sound is
/// gone counts as an empty slot and is logged by name.
fn push_clip_slots(app: &App, track_id: &str) {
    let s = app.session();
    let Some(t) = s.tracks.iter().find(|t| t.id == track_id) else { return };
    let clips: Vec<Option<crate::clips::LaunchSpec>> = t
        .clips
        .iter()
        .map(|c| {
            c.as_ref().and_then(|c| match app.clip_cache.get(&c.file) {
                Ok(audio) => Some(crate::clips::LaunchSpec {
                    mode: c.mode.clone(),
                    looped: c.looped,
                    gain: c.gain,
                    warped: if c.warp { app.clip_cache.warped(&audio, c.pitch) } else { None },
                    audio,
                    follow: c.follow,
                    follow_count: c.follow_count,
                    follow_chance: c.follow_chance,
                    pitch: c.pitch,
                    envelope: std::sync::Arc::from(c.envelope.as_slice()),
                }),
                Err(e) => {
                    applog::warn("clips", format!("{}: {e} (that slot counts as empty until the sound is back)", c.name));
                    None
                }
            })
        })
        .collect();
    let _ = app.engine.clip(crate::clips::Cmd::Slots { track: track_id.to_string(), clips });
}

// ------------------------------------------------------------ arrangement

/// Whether two sessions hold the same Arrangement (lanes, automation, loop).
fn arr_same(a: &Session, b: &Session) -> bool {
    a.arr_loop == b.arr_loop
        && a.tracks.len() == b.tracks.len()
        && a.tracks.iter().zip(&b.tracks).all(|(x, y)| x.id == y.id && x.arr == y.arr && x.auto_vol == y.auto_vol && x.auto_pan == y.auto_pan)
}

/// Hand the mixer every track's Arrangement lane, decoded, and the loop
/// brace. Quietly does nothing while the mixer is off; Play sends it again.
fn push_arr_from(app: &App, s: &Session) {
    if !app.engine.is_running() {
        return;
    }
    let mut lanes = std::collections::HashMap::new();
    for t in &s.tracks {
        if t.arr.is_empty() && t.auto_vol.is_empty() && t.auto_pan.is_empty() {
            continue;
        }
        let mut clips = Vec::with_capacity(t.arr.len());
        for c in t.arr.iter().filter(|c| !c.mute) {
            match app.clip_cache.get(&c.file) {
                Ok(audio) => clips.push(crate::arrange::Placed { start: c.start, len: c.len, offset: c.offset, gain: c.gain, looped: c.looped, audio }),
                Err(e) => applog::warn("arrange", format!("{}: {e} (it stays quiet until the sound is back)", c.name)),
            }
        }
        crate::arrange::sort_lane(&mut clips);
        lanes.insert(t.id.clone(), crate::arrange::Lane { clips, vol: t.auto_vol.clone(), pan: t.auto_pan.clone() });
    }
    let _ = app.engine.clip(crate::clips::Cmd::Arr(crate::arrange::ArrCmd::Table { lanes, lp: s.arr_loop }));
}

/// The transport for the page: playhead, marker, and the tempo to move the
/// playhead smoothly between polls.
fn arr_live(app: &App) -> Value {
    let live = app.engine.status().live;
    json!({
        "running": app.engine.is_running(),
        "arr": live.arr,
        "tempo": crate::fx::tempo_bpm(),
        "rev": app.rev.load(Ordering::Relaxed),
    })
}

/// A sound on the timeline may come from the clips folder or be one a
/// session clip already plays; nothing else on the disk.
/// A sound file dropped on the timeline: ?name= with the file as the body.
/// Saved into the clips folder and checked to play; answers {file, name,
/// seconds} for the page to place it with /app/arr/set.
fn arr_upload(app: &App, req: &Req) -> Out {
    let mut fresh = None;
    let raw = req.query.get("name").cloned().unwrap_or_else(|| "sound.wav".into());
    let (path, stem) = save_upload(req, &raw, &mut fresh)?;
    let file = path.to_string_lossy().into_owned();
    match app.clip_cache.get(&file) {
        Ok(audio) => Ok(json!({ "file": file, "name": stem, "seconds": audio.seconds() })),
        Err(e) => {
            if let Some(p) = fresh {
                let _ = std::fs::remove_file(p);
            }
            Err(bad(e))
        }
    }
}

fn arr_file_ok(s: &Session, file: &str) -> bool {
    let f = file.trim();
    if f.is_empty() {
        return false;
    }
    let p = std::path::Path::new(f);
    if p.starts_with(crate::clips::dir()) && !f.contains("..") {
        return true;
    }
    s.tracks.iter().any(|t| t.clips.iter().flatten().any(|c| c.file == f) || t.arr.iter().any(|c| c.file == f))
}

/// Wave and length of a timeline sound: ?track=&id= (n peaks, default 600).
fn arr_wave(app: &App, req: &Req) -> Out {
    let s = app.session();
    let id = clip_track(&s, &json!({ "track": req.query.get("track") }))?;
    let cid = req.query.get("id").cloned().unwrap_or_default();
    let n = req.query.get("n").and_then(|v| v.parse::<usize>().ok()).unwrap_or(600).clamp(16, 4000);
    let c = s.tracks.iter().find(|t| t.id == id).and_then(|t| t.arr.iter().find(|c| c.id == cid)).ok_or_else(|| bad("no such sound on that lane"))?;
    let audio = app.clip_cache.get(&c.file).map_err(|e| (409, e))?;
    Ok(json!({ "seconds": audio.seconds(), "peaks": audio.peaks(n) }))
}

/// Replace whole lanes in one step (one undo): {lanes: {track: [clip...]}}.
/// The page does moves, trims, copies and deletes and sends every lane it
/// touched. A clip without an id gets one.
fn arr_set(app: &App, b: Value) -> Out {
    let lanes = b["lanes"].as_object().ok_or_else(|| bad("send lanes: {track: [clips]}"))?;
    let mut want: Vec<(String, Vec<crate::arrange::ArrClip>)> = Vec::new();
    let s = app.session();
    for (who, v) in lanes {
        let id = clip_track(&s, &json!({ "track": who }))?;
        let mut clips: Vec<crate::arrange::ArrClip> = serde_json::from_value(v.clone()).map_err(|e| bad(format!("lane {who}: {e}")))?;
        for c in clips.iter_mut() {
            if !arr_file_ok(&s, &c.file) {
                return Err(bad(format!("\"{}\" is not a sound Etcher knows; add it as a clip first", c.name)));
            }
            c.start = (c.start * 1e6).round() / 1e6;
            c.len = (c.len * 1e6).round() / 1e6;
        }
        want.push((id, clips));
    }
    app.edit(|s| {
        for (id, mut clips) in want {
            let used: std::collections::HashSet<String> = s.tracks.iter().flat_map(|t| t.arr.iter().map(|c| c.id.clone())).collect();
            let mut n = used.len();
            let t = s.tracks.iter_mut().find(|t| t.id == id).ok_or("the track went away")?;
            for c in clips.iter_mut() {
                if c.id.trim().is_empty() {
                    loop {
                        n += 1;
                        let cand = format!("a{n}");
                        if !used.contains(&cand) {
                            c.id = cand;
                            break;
                        }
                    }
                }
            }
            clips.sort_by(|a, b| a.start.total_cmp(&b.start));
            t.arr = clips;
        }
        Ok(())
    })?;
    Ok(json!({ "session": app.session() }))
}

/// Draw a track's automation: {track, param: "vol"|"pan", points: [{b,v}]}.
fn arr_auto(app: &App, b: Value) -> Out {
    let s = app.session();
    let id = clip_track(&s, &b)?;
    let param = b["param"].as_str().unwrap_or("vol").to_string();
    let mut pts: Vec<crate::arrange::AutoPoint> = serde_json::from_value(b["points"].clone()).map_err(|e| bad(format!("points: {e}")))?;
    let (lo, hi) = if param == "pan" { (-1.0, 1.0) } else { (0.0, crate::session::LEVEL_MAX) };
    crate::arrange::tidy_points(&mut pts, lo, hi).map_err(bad)?;
    app.edit(|s| {
        let t = s.tracks.iter_mut().find(|t| t.id == id).ok_or("the track went away")?;
        match param.as_str() {
            "pan" => t.auto_pan = pts,
            "vol" => t.auto_vol = pts,
            _ => return Err("automation is vol or pan".into()),
        }
        Ok(())
    })?;
    Ok(json!({ "session": app.session() }))
}

/// Set the loop brace: {on?, start?, len?} in beats.
fn arr_loop(app: &App, b: Value) -> Out {
    app.edit(|s| {
        let mut lp = s.arr_loop;
        if let Some(v) = b["on"].as_bool() {
            lp.on = v;
        }
        if let Some(v) = b["start"].as_f64() {
            lp.start = v.max(0.0);
        }
        if let Some(v) = b["len"].as_f64() {
            lp.len = v;
        }
        lp.check()?;
        s.arr_loop = lp;
        Ok(())
    })?;
    Ok(json!({ "loop": app.session().arr_loop }))
}

/// {do: "play"|"stop"|"toggle"|"seek"|"back", beat?}.
fn arr_transport(app: &App, b: Value) -> Out {
    use crate::arrange::ArrCmd;
    let what = b["do"].as_str().unwrap_or("toggle");
    let cmd = match what {
        "play" => None,
        "toggle" => {
            if app.engine.status().live.arr.playing {
                Some(ArrCmd::Stop)
            } else {
                None
            }
        }
        "stop" => Some(ArrCmd::Stop),
        "seek" => Some(ArrCmd::Seek(b["beat"].as_f64().ok_or_else(|| bad("say which beat"))?)),
        "back" => Some(ArrCmd::Back),
        _ => return Err(bad("do is play, stop, toggle, seek or back")),
    };
    let cmd = match cmd {
        Some(c) => c,
        None => {
            if !app.engine.is_running() {
                app.start_routing().map_err(|e| (409, e))?;
            }
            push_arr_from(app, &app.session());
            if let Some(beat) = b["beat"].as_f64() {
                app.engine.clip(crate::clips::Cmd::Arr(ArrCmd::Seek(beat))).map_err(|e| (409, e))?;
            }
            ArrCmd::Play
        }
    };
    app.engine.clip(crate::clips::Cmd::Arr(cmd)).map_err(|e| (409, e))?;
    Ok(json!({ "ok": true }))
}

/// A file name that is safe to keep in the clips folder.
fn clip_file_name(name: &str) -> String {
    let n: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || " -_.()".contains(c) { c } else { '_' })
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .to_string();
    if n.is_empty() {
        "clip.wav".into()
    } else {
        n.chars().take(120).collect()
    }
}

/// Windows device names ("CON", "COM1", ...) can't be ordinary files there.
fn reserved_clip_stem(name: &str) -> bool {
    let stem = std::path::Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or("").trim().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && (b'1'..=b'9').contains(&stem.as_bytes()[3]))
}

/// One upload at a time writing its sound file, so two same-name uploads
/// cannot both pass the exists check and overwrite each other.
static CLIP_ADD_LOCK: Mutex<()> = Mutex::new(());

/// Upload a sound into a slot: POST /app/clips/add?track=&slot=&name= with
/// the file as the body. Or JSON {track, slot, file} for a file already on
/// the PC.
fn clip_add(app: &App, req: &Req) -> Out {
    // read_req already decoded the query once; don't decode again here.
    let q = |k: &str| req.query.get(k).cloned();
    // A sound written for this add is taken away again when the add is refused, so no orphan stays.
    let mut fresh: Option<std::path::PathBuf> = None;
    let out = clip_add_inner(app, req, &q, &mut fresh);
    if out.is_err() {
        if let Some(p) = fresh {
            let _ = std::fs::remove_file(p);
        }
    }
    out
}

/// Save an uploaded sound into the clips folder (an identical file already
/// there is reused). `fresh` is set when a new file was written, so a caller
/// that then refuses the add can take it away again.
fn save_upload(req: &Req, raw_name: &str, fresh: &mut Option<std::path::PathBuf>) -> Result<(std::path::PathBuf, String), (u16, String)> {
    let name = clip_file_name(raw_name);
    let ext = std::path::Path::new(&name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !crate::clips::EXTS.contains(&ext.as_str()) {
        return Err(bad(format!("{name} isn't a sound file (WAV, MP3, FLAC, OGG, M4A or AIFF)")));
    }
    if reserved_clip_stem(&name) {
        return Err(bad(format!("\"{name}\" can't be used as a file name on Windows")));
    }
    if req.body.is_empty() {
        return Err(bad("the sound file was empty"));
    }
    let dir = crate::clips::dir();
    std::fs::create_dir_all(&dir).map_err(|e| (409, format!("cannot make the clips folder: {e}")))?;
    let stem = std::path::Path::new(&name).file_stem().and_then(|e| e.to_str()).unwrap_or("clip").to_string();
    let path = {
        let _writing = lock(&CLIP_ADD_LOCK);
        let mut path = dir.join(&name);
        let mut i = 2;
        while path.exists() {
            if std::fs::read(&path).map(|old| old == req.body).unwrap_or(false) {
                break;
            }
            path = dir.join(format!("{stem} {i}.{ext}"));
            i += 1;
        }
        if !path.exists() {
            std::fs::write(&path, &req.body).map_err(|e| (409, format!("cannot save the sound: {e}")))?;
            *fresh = Some(path.clone());
        }
        path
    };
    Ok((path, stem))
}

fn clip_add_inner(app: &App, req: &Req, q: &dyn Fn(&str) -> Option<String>, fresh: &mut Option<std::path::PathBuf>) -> Out {
    let (b, file) = if let Some(track) = q("track") {
        let (path, stem) = save_upload(req, &q("name").unwrap_or_else(|| "clip.wav".into()), fresh)?;
        let slot = q("slot").and_then(|v| v.parse::<u64>().ok()).unwrap_or(u64::MAX);
        (json!({ "track": track, "slot": slot, "name": stem }), path.to_string_lossy().into_owned())
    } else {
        let b = req.json().map_err(bad)?;
        let f = b["file"].as_str().ok_or_else(|| bad("say which sound file"))?.trim().to_string();
        (b, f)
    };
    let audio = app.clip_cache.get(&file).map_err(bad)?;
    let s = app.session();
    let id = clip_track(&s, &b)?;
    let t = s.tracks.iter().find(|t| t.id == id).ok_or_else(|| bad("that track went away"))?;
    // No slot given: the first empty one.
    let slot = match b["slot"].as_u64() {
        Some(n) if (n as usize) < crate::clips::MAX_SLOTS => n as usize,
        _ => t.clips.iter().position(|c| c.is_none()).unwrap_or(t.clips.len()),
    };
    if slot >= crate::clips::MAX_SLOTS {
        return Err(bad("this track's slots are full"));
    }
    let name = b["name"].as_str().map(str::to_string).unwrap_or_else(|| {
        std::path::Path::new(&file).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Clip".into())
    });
    // Replacing the sound in an occupied slot (Replace Sound) keeps that
    // clip's playing settings; only the name and file are new.
    let keep = t.clips.get(slot).cloned().flatten().unwrap_or_default();
    let clip = crate::clips::Clip { name: name.clone(), file, ..keep };
    app.edit(|s| {
        let t = s.tracks.iter_mut().find(|t| t.id == id).ok_or("the track went away")?;
        put_clip(t, slot, Some(clip));
        Ok(())
    })?;
    push_clip_slots(app, &id);
    applog::info("clips", format!("added {name} ({:.1} s)", audio.seconds()));
    Ok(json!({ "slot": slot, "seconds": audio.seconds(), "session": app.session() }))
}

/// Change a clip: {track, slot, name, mode, loop, gain, color, file, follow, follow_count, follow_chance, pitch, envelope}.
fn clip_set(app: &App, b: Value) -> Out {
    let s = app.session();
    let id = clip_track(&s, &b)?;
    let slot = clip_slot(&b, "slot")?;
    let was_file = s.tracks.iter().find(|t| t.id == id).and_then(|t| t.clips.get(slot).cloned().flatten()).map(|c| c.file);
    if let Some(f) = b["file"].as_str() {
        app.clip_cache.get(f).map_err(bad)?;
    }
    let envelope: Option<Vec<crate::clips::EnvPoint>> = match &b["envelope"] {
        Value::Null => None,
        v => Some(serde_json::from_value(v.clone()).map_err(|_| bad("a volume envelope is a list of points, each with a time t and a level v"))?),
    };
    app.edit(|s| {
        let t = s.tracks.iter_mut().find(|t| t.id == id).ok_or("the track went away")?;
        let mut c = t.clips.get(slot).cloned().flatten().ok_or("that slot is empty")?;
        if let Some(v) = b["pitch"].as_f64() {
            c.pitch = v as f32;
        }
        if let Some(v) = envelope {
            c.envelope = v;
        }
        if let Some(v) = b["name"].as_str() {
            c.name = v.trim().to_string();
        }
        if let Some(v) = b["mode"].as_str() {
            c.mode = v.trim().to_lowercase();
        }
        if let Some(v) = b["loop"].as_bool() {
            c.looped = v;
        }
        if let Some(v) = b["gain"].as_f64() {
            c.gain = v as f32;
        }
        if let Some(v) = b["color"].as_str() {
            c.color = v.trim().to_string();
        }
        if let Some(v) = b["file"].as_str() {
            c.file = v.trim().to_string();
        }
        if let Some(v) = b["follow"].as_u64() {
            c.follow = v.min(255) as u8;
        }
        if let Some(v) = b["follow_count"].as_u64() {
            c.follow_count = v.min(255) as u8;
        }
        if let Some(v) = b["follow_chance"].as_u64() {
            c.follow_chance = v.min(255) as u8;
        }
        if let Some(v) = b["warp"].as_bool() {
            c.warp = v;
        }
        c.tidy();
        put_clip(t, slot, Some(c));
        Ok(())
    })?;
    push_clip_slots(app, &id);
    // Same sound, new settings: retune the playing voice in place. A file
    // change goes through the slot push's reconcile instead (old voice fades).
    let file_changed = b["file"].as_str().is_some_and(|f| Some(f.trim().to_string()) != was_file);
    if !file_changed {
        let now = app.session();
        if let Some(c) = now.tracks.iter().find(|t| t.id == id).and_then(|t| t.clips.get(slot).cloned().flatten()) {
            let _ = app.engine.clip(crate::clips::Cmd::Update { track: id.clone(), slot, looped: c.looped, gain: c.gain, mode: c.mode, follow: c.follow, follow_count: c.follow_count, follow_chance: c.follow_chance });
        }
    }
    Ok(json!({ "session": app.session() }))
}

/// The outline of a clip's sound, for drawing its envelope over:
/// ?track=&slot= gives its length in seconds and up to 400 peaks, 0 to 1.
fn clip_wave(app: &App, req: &Req) -> Out {
    let s = app.session();
    let id = clip_track(&s, &json!({ "track": req.query.get("track") }))?;
    let slot = clip_slot(&json!({ "slot": req.query.get("slot").and_then(|v| v.parse::<u64>().ok()) }), "slot")?;
    let c = s.tracks.iter().find(|t| t.id == id).and_then(|t| t.clips.get(slot).cloned().flatten()).ok_or_else(|| bad("that slot is empty"))?;
    let audio = app.clip_cache.get(&c.file).map_err(|e| (409, e))?;
    Ok(json!({ "seconds": audio.seconds(), "peaks": audio.peaks(400) }))
}

fn playing_slot(app: &App, id: &str) -> Option<usize> {
    app.engine.status().live.strips.iter().find(|l| l.id == id).and_then(|l| l.clip.as_ref()).map(|c| c.slot)
}

/// Empty a slot: {track, slot}. A clip that is playing stops.
fn clip_remove(app: &App, b: Value) -> Out {
    let s = app.session();
    let id = clip_track(&s, &b)?;
    let slot = clip_slot(&b, "slot")?;
    if playing_slot(app, &id) == Some(slot) {
        let _ = app.engine.clip(crate::clips::Cmd::Stop { track: id.clone() });
    }
    app.edit(|s| {
        let t = s.tracks.iter_mut().find(|t| t.id == id).ok_or("the track went away")?;
        put_clip(t, slot, None);
        Ok(())
    })?;
    push_clip_slots(app, &id);
    Ok(json!({ "session": app.session() }))
}

/// Drag a clip to another slot: {track, slot, to_track, to_slot, copy}.
/// A clip already there swaps places, unless it is a copy.
fn clip_move(app: &App, b: Value) -> Out {
    let s = app.session();
    let from = clip_track(&s, &b)?;
    let slot = clip_slot(&b, "slot")?;
    let to_name = match &b["to_track"] {
        Value::Null => from.clone(),
        Value::String(t) => t.clone(),
        _ => return Err(bad("to_track must be a track name")),
    };
    let to = clip_track(&s, &json!({ "track": to_name }))?;
    let to_slot = clip_slot(&b, "to_slot")?;
    let copy = match &b["copy"] {
        Value::Null => false,
        Value::Bool(v) => *v,
        _ => return Err(bad("copy must be true or false")),
    };
    app.edit(|s| {
        let get = |s: &Session, id: &str, n: usize| s.tracks.iter().find(|t| t.id == id).and_then(|t| t.clips.get(n).cloned().flatten());
        let a = get(s, &from, slot).ok_or("that slot is empty")?;
        let there = get(s, &to, to_slot);
        if let Some(t) = s.tracks.iter_mut().find(|t| t.id == to) {
            put_clip(t, to_slot, Some(a));
        }
        if !copy && (from != to || slot != to_slot) {
            if let Some(t) = s.tracks.iter_mut().find(|t| t.id == from) {
                put_clip(t, slot, there);
            }
        }
        Ok(())
    })?;
    push_clip_slots(app, &from);
    if to != from {
        push_clip_slots(app, &to);
    }
    Ok(json!({ "session": app.session() }))
}

/// A slot pressed or let go: {track, slot}. A press on an empty slot stops
/// the track, like Live's empty-slot stop.
fn clip_press(app: &App, b: Value, down: bool) -> Out {
    let s = app.session();
    let id = clip_track(&s, &b)?;
    let slot = clip_slot(&b, "slot")?;
    let t = s.tracks.iter().find(|t| t.id == id).ok_or_else(|| bad("that track went away"))?;
    let cmd = if !down {
        crate::clips::Cmd::Release { track: id.clone(), slot }
    } else {
        match t.clips.get(slot).cloned().flatten() {
            None => crate::clips::Cmd::Stop { track: id.clone() },
            Some(c) => {
                let audio = app.clip_cache.get(&c.file).map_err(|e| (409, e))?;
                crate::clips::Cmd::Press { track: id.clone(), slot, mode: c.mode, looped: c.looped, gain: c.gain, audio }
            }
        }
    };
    if down {
        push_clip_slots(app, &id);
    }
    app.engine.clip(cmd).map_err(|e| (409, e))?;
    Ok(json!({ "ok": true }))
}

/// Stop one track's clip ({track}), or every clip ({}).
fn clip_stop(app: &App, b: Value) -> Out {
    let cmd = if b.get("track").is_some() || b.get("strip").is_some() {
        crate::clips::Cmd::Stop { track: clip_track(&app.session(), &b)? }
    } else {
        crate::clips::Cmd::StopAll
    };
    app.engine.clip(cmd).map_err(|e| (409, e))?;
    Ok(json!({ "ok": true }))
}

/// Fire a scene: {row}. Each track plays its clip in that row; a track with
/// an empty slot there stops, as in Live.
fn clip_scene(app: &App, b: Value) -> Out {
    let row = clip_slot(&b, "row")?;
    let s = app.session();
    let mut plays = Vec::new();
    let mut stops = Vec::new();
    let mut failed = Vec::new();
    for t in &s.tracks {
        match t.clips.get(row).cloned().flatten() {
            Some(c) => match app.clip_cache.get(&c.file) {
                Ok(audio) => plays.push((t.id.clone(), row, c.looped, c.gain, audio)),
                // One missing sound must not abort the whole scene: that
                // track stops (as for an empty slot) and is reported.
                Err(e) => {
                    stops.push(t.id.clone());
                    failed.push(json!({ "track": t.id, "name": c.name, "error": e }));
                }
            },
            None => stops.push(t.id.clone()),
        }
    }
    for t in &s.tracks {
        push_clip_slots(app, &t.id);
    }
    app.engine.clip(crate::clips::Cmd::Scene { plays, stops }).map_err(|e| (409, e))?;
    Ok(json!({ "ok": true, "failed": failed }))
}

/// Name or colour a scene row: {row, name, color}.
fn scene_set(app: &App, b: Value) -> Out {
    let row = clip_slot(&b, "row")?;
    app.edit(|s| {
        if s.scenes.len() <= row {
            s.scenes.resize(row + 1, crate::clips::Scene::default());
        }
        if let Some(v) = b["name"].as_str() {
            s.scenes[row].name = v.trim().to_string();
        }
        if let Some(v) = b["color"].as_str() {
            s.scenes[row].color = v.trim().to_string();
        }
        while s.scenes.last().is_some_and(|x| x.name.is_empty() && x.color.is_empty()) {
            s.scenes.pop();
        }
        Ok(())
    })?;
    Ok(json!({ "session": app.session() }))
}

#[derive(Clone, Copy, PartialEq)]
enum SceneOp {
    Insert,
    Duplicate,
    Remove,
}

/// Live's Insert Scene, Duplicate Scene and Delete Scene: {row}. Insert puts
/// an empty row at `row`; Duplicate copies `row` (clips, name, colour) into a
/// new row under it; Remove takes the row out and moves the rows under it up.
fn scene_rows(app: &App, b: Value, op: SceneOp) -> Out {
    let row = clip_slot(&b, "row")?;
    let at = if op == SceneOp::Duplicate { row + 1 } else { row };
    app.edit(|s| scene_rows_in(s, row, op))?;
    // The player's slot numbers follow the rows, so playing clips keep
    // showing on the right slot (and a removed row's clip stops).
    let _ = app.engine.clip(crate::clips::Cmd::Rows { at, gone: op == SceneOp::Remove });
    for t in app.session().tracks {
        push_clip_slots(app, &t.id);
    }
    Ok(json!({ "session": app.session() }))
}

fn scene_rows_in(s: &mut Session, row: usize, op: SceneOp) -> Result<(), String> {
    let max = crate::clips::MAX_SLOTS;
    let used = s.tracks.iter().map(|t| t.clips.len()).chain([s.scenes.len()]).max().unwrap_or(0);
    if op != SceneOp::Remove && used.max(row + 1) >= max {
        return Err(format!("there can be at most {max} scenes"));
    }
    match op {
        SceneOp::Remove => {
            for t in s.tracks.iter_mut() {
                if row < t.clips.len() {
                    t.clips.remove(row);
                }
            }
            if row < s.scenes.len() {
                s.scenes.remove(row);
            }
        }
        SceneOp::Insert | SceneOp::Duplicate => {
            let at = if op == SceneOp::Duplicate { row + 1 } else { row };
            for t in s.tracks.iter_mut() {
                if at <= t.clips.len() {
                    let c = if op == SceneOp::Duplicate { t.clips.get(row).cloned().flatten() } else { None };
                    t.clips.insert(at, c);
                }
            }
            if at <= s.scenes.len() {
                let sc = if op == SceneOp::Duplicate { s.scenes.get(row).cloned().unwrap_or_default() } else { crate::clips::Scene::default() };
                s.scenes.insert(at, sc);
            } else if op == SceneOp::Duplicate {
                if let Some(sc) = s.scenes.get(row).cloned() {
                    s.scenes.resize(at, crate::clips::Scene::default());
                    s.scenes.push(sc);
                }
            }
        }
    }
    for t in s.tracks.iter_mut() {
        while matches!(t.clips.last(), Some(None)) {
            t.clips.pop();
        }
    }
    while s.scenes.last().is_some_and(|x| x.name.is_empty() && x.color.is_empty()) {
        s.scenes.pop();
    }
    Ok(())
}

/// A strip's current settings as JSON, to turn "toggle" into a real value.
pub(crate) fn strip_now(s: &Session, id: &str) -> Value {
    if id == MASTER {
        return json!(s.master);
    }
    s.tracks
        .iter()
        .find(|t| t.id == id)
        .map(|t| json!(t))
        .or_else(|| s.returns.iter().find(|r| r.id == id).map(|r| json!(r)))
        .or_else(|| s.groups.iter().find(|g| g.id == id).map(|g| json!(g)))
        .unwrap_or(Value::Null)
}

/// Live change from the page, a Stream Deck or MIDI button:
/// {strip, volume, pan, mute, solo, arm, monitor, to, from, input, effects,
/// name, color, icon, sends}. A switch can be true, false or "toggle".
fn session_set(app: &App, b: Value) -> Out {
    let who = b["strip"].as_str().or(b["track"].as_str()).ok_or_else(|| bad("say which strip"))?.to_string();
    let mut ch = b.as_object().cloned().unwrap_or_default();
    ch.remove("strip");
    ch.remove("track");
    // Optional per-strip sequence number: a throttled post that lands after
    // a newer one for the same strip is dropped instead of snapping back.
    let seq = match ch.remove("seq") {
        None => None,
        Some(v) => Some(v.as_u64().ok_or_else(|| bad("seq must be a whole number"))?),
    };
    // Exclusive solo: every other strip unsolos in the same edit, so one Ctrl+Z puts the whole set back.
    let alone = ch.remove("solo_alone").and_then(|v| v.as_bool()).unwrap_or(false);
    let mut said = String::new();
    app.edit(|s| {
        let id = s.resolve(&who).ok_or_else(|| format!("no track called \"{who}\""))?;
        if let Some(n) = seq {
            if !seq_fresh(&lock(&app.set_seq), &id, n) {
                return Ok(());
            }
        }
        if alone {
            s.tracks.iter_mut().filter(|t| t.id != id).for_each(|t| t.solo = false);
            s.returns.iter_mut().filter(|r| r.id != id).for_each(|r| r.solo = false);
            s.groups.iter_mut().filter(|g| g.id != id).for_each(|g| g.solo = false);
        }
        let now = strip_now(s, &id);
        for k in ["mute", "solo", "arm", "monitor"] {
            if ch.get(k).and_then(Value::as_str) == Some("toggle") {
                ch.insert(k.into(), json!(!now[k].as_bool().unwrap_or(false)));
            }
        }
        // Like Ableton: a track still on its starter name ("3 Audio") takes
        // the name of the sound it now listens to.
        if !ch.contains_key("name") {
            let starter = now["name"].as_str().is_some_and(is_starter_name);
            if let (true, Some(f)) = (starter, ch.get("from").and_then(|v| serde_json::from_value::<SourceSpec>(v.clone()).ok())) {
                if !f.name().starts_with("etcher:") {
                    ch.insert("name".into(), json!(source_name(&f)));
                }
            }
        }
        s.set(&id, &ch)?;
        if let Some(n) = seq {
            lock(&app.set_seq).insert(id.clone(), n);
        }
        let name = s.name_of(&id).unwrap_or_else(|| who.clone());
        let after = strip_now(s, &id);
        let is = |k: &str| after[k].as_bool() == Some(true);
        said = if ch.contains_key("mute") {
            format!("{name} {}", if is("mute") { "muted" } else { "unmuted" })
        } else if ch.contains_key("arm") {
            format!("{name} {}", if is("arm") { "armed" } else { "disarmed" })
        } else if ch.contains_key("solo") {
            format!("{name} {}", if is("solo") { "soloed" } else { "unsoloed" })
        } else if let Some(m) = ch.get("sends").and_then(Value::as_object) {
            m.keys()
                .filter_map(|k| {
                    let rid = s.resolve(k)?;
                    let snd = &after["sends"][&rid];
                    if snd.is_null() {
                        return Some(format!("{name} no longer sends to {}", s.name_of(&rid)?));
                    }
                    let off = snd["off"].as_bool().unwrap_or(false);
                    Some(format!("{name} {} {}", if off { "taken out of" } else { "plays into" }, s.name_of(&rid)?))
                })
                .collect::<Vec<_>>()
                .join(", ")
        } else if ch.keys().any(|k| k != "volume" && k != "pan") {
            format!("{name} changed")
        } else {
            String::new()
        };
        Ok(())
    })?;
    if !said.is_empty() {
        applog::info("routing", said.clone());
    }
    let mut v = session_view(app);
    v["message"] = json!(said);
    Ok(v)
}

/// One cell of the patchbay grid: {from, to, level}. `from` is a track or
/// return, `to` a return (a send), "master" or "device:Name", `level` the
/// linear level 0 to 4 (+12 dB). No level (or null) breaks the wire. Applies live.
fn patch_set(app: &App, b: Value) -> Out {
    let from = b["from"].as_str().ok_or_else(|| bad("say which strip the wire starts at"))?.to_string();
    let to = b["to"].as_str().ok_or_else(|| bad("say where the wire ends"))?.to_string();
    let level = match &b["level"] {
        Value::Null => None,
        v => Some(v.as_f64().ok_or_else(|| bad("level must be a number"))? as f32),
    };
    let mut done = json!({});
    app.edit(|s| {
        done = s.patch(&from, &to, level)?;
        Ok(())
    })?;
    applog::info("routing", done["said"].as_str().unwrap_or("patch changed").to_string());
    let mut v = session_view(app);
    v["message"] = done["said"].clone();
    v["replaced"] = done["replaced"].clone();
    Ok(v)
}

/// Add a MIDI track ("{n} MIDI" unless named) and give back its id. It has no
/// audio input: the first plugin of its effects chain plays the notes.
fn add_midi_track(s: &mut Session, name: Option<String>, midi_from: &str, midi_channel: u8, effects: &str, to: Option<String>) -> String {
    let id = s.new_id("t");
    let name = name.unwrap_or_else(|| format!("{} MIDI", s.tracks.len() + 1));
    s.tracks.push(Track {
        id: id.clone(),
        name,
        width: 0,
        kind: "midi".into(),
        midi_from: midi_from.into(),
        midi_channel,
        color: String::new(),
        icon: String::new(),
        from: None,
        input: String::new(),
        mic: None,
        monitor: true,
        effects: effects.into(),
        volume: 1.0,
        pan: 0.0,
        mute: false,
        solo: false,
        group: String::new(),
        delay_ms: 0.0,
        low_delay: false,
        arm: false,
        to: to.unwrap_or_else(|| "master".into()),
        sends: Default::default(),
        clips: Vec::new(),
        arr: Vec::new(),
        auto_vol: Vec::new(),
        auto_pan: Vec::new(),
    });
    id
}

fn session_add(app: &App, b: Value) -> Out {
    let kind = match &b["kind"] {
        Value::Null => "track".to_string(),
        Value::String(k) => k.clone(),
        _ => return Err(bad("kind must be words: track, midi or return")),
    };
    let from: Option<SourceSpec> = match &b["from"] {
        Value::Null => None,
        v => Some(serde_json::from_value(v.clone()).map_err(|_| bad("from must be {device} or {process}"))?),
    };
    let name = opt_str(&b, "name")?.map(|s| s.trim().to_string()).filter(|n| !n.is_empty());
    let to = opt_str(&b, "to")?;
    let effects = opt_str(&b, "effects")?.unwrap_or_default();
    let input = opt_str(&b, "input")?.unwrap_or_default();
    let midi_from = opt_str(&b, "midi_from")?.map(|s| s.trim().to_string()).unwrap_or_default();
    let midi_channel = match &b["midi_channel"] {
        Value::Null => 0,
        v => v.as_u64().filter(|n| *n <= 16).ok_or_else(|| bad("midi_channel must be a whole number from 0 (every channel) to 16"))? as u8,
    };
    let id = app.edit(|s| match kind.as_str() {
        "midi" => Ok(add_midi_track(s, name.clone(), &midi_from, midi_channel, &effects, to.clone())),
        "track" => {
            let id = s.new_id("t");
            let name = name.clone().unwrap_or_else(|| from.as_ref().map(source_name).unwrap_or_else(|| format!("{} Audio", s.tracks.len() + 1)));
            s.tracks.push(Track {
                id: id.clone(),
                name,
                width: 0,
                kind: "audio".into(),
                midi_from: String::new(),
                midi_channel: 0,
                color: String::new(),
                icon: if from.as_ref().is_some_and(|f| f.kind() == "app") { "app".into() } else { String::new() },
                from: from.clone(),
                input: input.clone(),
                mic: None,
                monitor: true,
                effects: effects.clone(),
                volume: 1.0,
                pan: 0.0,
                mute: false,
                solo: false,
                group: String::new(),
                delay_ms: 0.0,
                low_delay: false,
                arm: false,
                to: to.clone().unwrap_or_else(|| "master".into()),
                sends: Default::default(),
                clips: Vec::new(),
                arr: Vec::new(),
                auto_vol: Vec::new(),
                auto_pan: Vec::new(),
            });
            Ok(id)
        }
        "return" => {
            let id = s.new_id("r");
            let letter = (b'A' + (s.returns.len() % 26) as u8) as char;
            s.returns.push(Return {
                id: id.clone(),
                name: name.clone().unwrap_or_else(|| format!("{letter} Return")),
                width: 0,
                color: String::new(),
                icon: String::new(),
                effects: effects.clone(),
                volume: 1.0,
                pan: 0.0,
                mute: false,
                solo: false,
                group: String::new(),
                delay_ms: 0.0,
                low_delay: false,
                arm: false,
                to: to.clone().unwrap_or_else(|| "master".into()),
            });
            Ok(id)
        }
        _ => Err("kind is track, midi or return".into()),
    })?;
    applog::info("routing", format!("added {}", app.session().name_of(&id).unwrap_or_default()));
    let mut v = session_view(app);
    v["id"] = json!(id);
    Ok(v)
}

/// Drop every group no track or return plays through any more, so an empty
/// group never lingers in the set.
fn prune_empty_groups(s: &mut Session) {
    let used: Vec<String> = s.tracks.iter().map(|t| t.group.clone()).chain(s.returns.iter().map(|r| r.group.clone())).collect();
    s.groups.retain(|g| used.iter().any(|u| u == &g.id));
}

/// Group the named tracks under one new group strip: {strips: [ids]}. One
/// edit, so grouping is one undo step. Members are made contiguous at the
/// first picked track's place. Gives back the group id with the session.
fn session_group(app: &App, b: Value) -> Out {
    let who: Vec<String> = b["strips"]
        .as_array()
        .ok_or_else(|| bad("say which tracks to group (strips)"))?
        .iter()
        .map(|v| v.as_str().map(str::to_string).ok_or_else(|| bad("strips must be a list of track names")))
        .collect::<Result<Vec<String>, (u16, String)>>()?;
    let id = app.edit(|s| {
        let mut picked: Vec<String> = Vec::new();
        for w in &who {
            let rid = s.resolve(w).ok_or_else(|| format!("no track called \"{w}\""))?;
            if !s.tracks.iter().any(|t| t.id == rid) {
                return Err(format!("\"{w}\" can't be grouped: only tracks can"));
            }
            if !picked.contains(&rid) {
                picked.push(rid);
            }
        }
        if picked.len() < 2 {
            return Err("pick at least two tracks to group".into());
        }
        let mut n = 1;
        while s.groups.iter().any(|g| g.name.eq_ignore_ascii_case(&format!("Group {n}"))) {
            n += 1;
        }
        let gid = s.new_id("g");
        s.groups.push(Group {
            id: gid.clone(),
            name: format!("Group {n}"),
            width: 0,
            color: String::new(),
            icon: String::new(),
            effects: String::new(),
            volume: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
            delay_ms: 0.0,
            arm: false,
            collapsed: false,
            to: "master".into(),
        });
        for t in s.tracks.iter_mut() {
            if picked.contains(&t.id) {
                t.group = gid.clone();
            }
        }
        // Members together at the first picked track's place, in track order.
        let first = s.tracks.iter().position(|t| picked.contains(&t.id)).unwrap_or(0);
        let mut members: Vec<Track> = Vec::new();
        let mut rest: Vec<Track> = Vec::new();
        for t in std::mem::take(&mut s.tracks) {
            if picked.contains(&t.id) {
                members.push(t);
            } else {
                rest.push(t);
            }
        }
        let at = first.min(rest.len());
        for (k, m) in members.into_iter().enumerate() {
            rest.insert(at + k, m);
        }
        s.tracks = rest;
        prune_empty_groups(s);
        Ok(gid)
    })?;
    applog::info("routing", format!("grouped tracks under {}", app.session().name_of(&id).unwrap_or_default()));
    let mut v = session_view(app);
    v["id"] = json!(id);
    Ok(v)
}

/// Ungroup: {group: id or name} or {strip: a member or the group}. The
/// tracks stay; only their group strip goes. One edit, one undo step.
fn session_ungroup(app: &App, b: Value) -> Out {
    let who = b["group"].as_str().or(b["strip"].as_str()).or(b["track"].as_str()).ok_or_else(|| bad("say which group to ungroup"))?.to_string();
    let mut name = String::new();
    app.edit(|s| {
        let id = s.resolve(&who).ok_or_else(|| format!("no track called \"{who}\""))?;
        let gid = if s.groups.iter().any(|g| g.id == id) {
            id.clone()
        } else if let Some(t) = s.tracks.iter().find(|t| t.id == id) {
            if t.group.is_empty() {
                return Err(format!("\"{}\" is not in a group", t.name));
            }
            t.group.clone()
        } else if let Some(r) = s.returns.iter().find(|r| r.id == id) {
            if r.group.is_empty() {
                return Err(format!("\"{}\" is not in a group", r.name));
            }
            r.group.clone()
        } else {
            return Err("the master is not in a group".into());
        };
        name = s.name_of(&gid).unwrap_or_default();
        for t in s.tracks.iter_mut() {
            if t.group == gid {
                t.group = String::new();
            }
        }
        for r in s.returns.iter_mut() {
            if r.group == gid {
                r.group = String::new();
            }
        }
        s.groups.retain(|g| g.id != gid);
        Ok(())
    })?;
    applog::info("routing", format!("ungrouped {name}; its tracks stay"));
    Ok(session_view(app))
}

fn strip_arg(s: &Session, b: &Value) -> Result<String, String> {
    let who = b["strip"].as_str().ok_or("say which strip")?;
    s.resolve(who).ok_or_else(|| format!("no track called \"{who}\""))
}

fn session_remove(app: &App, b: Value) -> Out {
    let mut name = String::new();
    app.edit(|s| {
        let id = strip_arg(s, &b)?;
        if id == MASTER {
            return Err("the master can't be removed".into());
        }
        name = s.name_of(&id).unwrap_or_default();
        if s.groups.iter().any(|g| g.id == id) {
            // Deleting a group strip ungroups its tracks; they stay.
            for t in s.tracks.iter_mut() {
                if t.group == id {
                    t.group = String::new();
                }
            }
            for r in s.returns.iter_mut() {
                if r.group == id {
                    r.group = String::new();
                }
            }
            s.groups.retain(|g| g.id != id);
            return Ok(());
        }
        s.tracks.retain(|t| t.id != id);
        if s.returns.iter().any(|r| r.id == id) {
            s.returns.retain(|r| r.id != id);
            for t in s.tracks.iter_mut() {
                t.sends.remove(&id);
            }
        }
        prune_empty_groups(s);
        Ok(())
    })?;
    applog::info("routing", format!("removed {name}"));
    Ok(session_view(app))
}

fn shift<T>(v: &mut Vec<T>, from: usize, to: usize) {
    let x = v.remove(from);
    let to = to.min(v.len());
    v.insert(to, x);
}

fn session_move(app: &App, b: Value) -> Out {
    let to = b["index"].as_u64().ok_or_else(|| bad("index missing"))? as usize;
    app.edit(|s| {
        let id = strip_arg(s, &b)?;
        if s.groups.iter().any(|g| g.id == id) {
            // One edit, so the whole block move is one undo step.
            s.move_group(&id, to)?;
            return Ok(());
        }
        if let Some(i) = s.tracks.iter().position(|t| t.id == id) {
            shift(&mut s.tracks, i, to);
        } else if let Some(i) = s.returns.iter().position(|r| r.id == id) {
            shift(&mut s.returns, i, to);
        } else {
            return Err("the master stays where it is".into());
        }
        Ok(())
    })?;
    Ok(session_view(app))
}

fn session_duplicate(app: &App, b: Value) -> Out {
    let id = app.edit(|s| {
        let id = strip_arg(s, &b)?;
        if let Some(i) = s.tracks.iter().position(|t| t.id == id) {
            let mut t = s.tracks[i].clone();
            t.id = s.new_id("t");
            t.name = format!("{} copy", t.name);
            t.arm = false;
            t.solo = false;
            let nid = t.id.clone();
            s.tracks.insert(i + 1, t);
            Ok(nid)
        } else if let Some(i) = s.returns.iter().position(|r| r.id == id) {
            let mut r = s.returns[i].clone();
            r.id = s.new_id("r");
            r.name = format!("{} copy", r.name);
            r.arm = false;
            r.solo = false;
            let nid = r.id.clone();
            s.returns.insert(i + 1, r);
            Ok(nid)
        } else if s.groups.iter().any(|g| g.id == id) {
            Err("duplicate the tracks inside the group instead".into())
        } else {
            Err("the master can't be copied".into())
        }
    })?;
    let mut v = session_view(app);
    v["id"] = json!(id);
    Ok(v)
}

fn record(app: &App, b: Value) -> Out {
    let now = app.engine.recording();
    let on = match &b["on"] {
        Value::Null => !now,
        v => flag(v, now).ok_or_else(|| bad("on must be true, false or \"toggle\""))?,
    };
    if on {
        let s = app.session();
        let armed = s.tracks.iter().any(|t| t.arm) || s.returns.iter().any(|r| r.arm) || s.groups.iter().any(|g| g.arm) || s.master.arm;
        if !armed {
            return Err((409, "Nothing is armed. Press a strip's record button first.".into()));
        }
    }
    app.engine.set_recording(on).map_err(|e| (409, e))?;
    Ok(session_view(app))
}

fn flag(v: &Value, old: bool) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) if s == "toggle" => Some(!old),
        _ => None,
    }
}

/// The strips in the old route-list shape, for the command line and the
/// assistant tools.
fn routes(app: &App) -> Value {
    let s = app.session();
    let st = app.engine.status();
    let live = |id: &str| st.live.strips.iter().find(|l| l.id == id).cloned();
    let mut list: Vec<Value> = Vec::new();
    for t in &s.tracks {
        let l = live(&t.id);
        let sends: Vec<String> = t.sends.iter().filter(|(_, v)| !v.off && v.level > 0.0).filter_map(|(k, _)| s.name_of(k)).collect();
        list.push(json!({
            "id": t.id,
            "label": t.name,
            "kind": t.from.as_ref().map(|f| f.kind()).unwrap_or("empty"),
            "source": t.from.as_ref().map(|f| f.name().to_string()).unwrap_or_default(),
            "source_name": t.from.as_ref().map(source_name).unwrap_or_default(),
            "to": dest_name(&s, &t.to),
            "sends": sends,
            "gain": t.volume,
            "enabled": !t.mute,
            "effects": t.effects,
            "state": l.as_ref().map(|l| l.state),
            "detail": l.as_ref().map(|l| l.detail.clone()),
            "peak": l.as_ref().map(|l| l.peak[0].max(l.peak[1])).unwrap_or(0.0),
        }));
    }
    for r in &s.returns {
        let l = live(&r.id);
        list.push(json!({
            "id": r.id,
            "label": r.name,
            "kind": "return",
            "source": "",
            "source_name": "sends",
            "to": dest_name(&s, &r.to),
            "gain": r.volume,
            "enabled": !r.mute,
            "effects": r.effects,
            "state": l.as_ref().map(|l| l.state),
            "detail": l.as_ref().map(|l| l.detail.clone()),
            "peak": l.as_ref().map(|l| l.peak[0].max(l.peak[1])).unwrap_or(0.0),
        }));
    }
    json!({ "file": session::path().to_string_lossy(), "running": st.running, "routes": list })
}

/// Switch one strip on or off by name: {route, on (true, false, or left out
/// to flip), effects}.
fn route_enable(app: &App, b: Value) -> Out {
    let want = b["route"].as_str().ok_or_else(|| bad("route missing"))?.trim().to_string();
    let mut said = String::new();
    app.edit(|s| {
        let id = s.resolve(&want).ok_or_else(|| {
            let names: Vec<String> = s.tracks.iter().map(|t| t.name.clone()).chain(s.returns.iter().map(|r| r.name.clone())).collect();
            format!("no track called \"{want}\". Tracks: {}", names.join(", "))
        })?;
        let muted = strip_now(s, &id)["mute"].as_bool().unwrap_or(false);
        let on = match &b["on"] {
            Value::Bool(on) => *on,
            Value::Null => muted,
            _ => return Err("on must be true or false (or left out to flip)".into()),
        };
        let mut ch = serde_json::Map::new();
        ch.insert("mute".into(), json!(!on));
        if let Some(e) = b["effects"].as_str() {
            ch.insert("effects".into(), json!(e.trim()));
        }
        s.set(&id, &ch)?;
        said = format!("{} {}", s.name_of(&id).unwrap_or_default(), if on { "on" } else { "off" });
        Ok(())
    })?;
    applog::info("routing", said);
    Ok(routes(app))
}

fn names_match(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    !b.is_empty() && (a.contains(&b) || b.contains(&a))
}

/// One scanned device as the picker needs it, cached for a few seconds:
/// re-enumerating WASAPI and asking every device its format on each
/// 5-second poll is wasteful, and a 3-second-old list is invisible.
#[derive(Clone)]
struct CachedDevice {
    ep: wasapi::Endpoint,
    channels: Option<u16>,
    rate: Option<u32>,
}

static DEVICE_SCAN: Mutex<Option<(std::time::Instant, Vec<CachedDevice>)>> = Mutex::new(None);

fn device_scan() -> Vec<CachedDevice> {
    {
        let held = lock(&DEVICE_SCAN);
        if let Some((at, list)) = &*held {
            if at.elapsed() < Duration::from_secs(3) {
                return list.clone();
            }
        }
    }
    let scanned = wasapi::devices().unwrap_or_default();
    let list: Vec<CachedDevice> = scanned
        .iter()
        .map(|(ep, dev)| {
            let fmt = wasapi::mix_format(dev).ok();
            CachedDevice { ep: ep.clone(), channels: fmt.map(|f| f.0), rate: fmt.map(|f| f.1) }
        })
        .collect();
    *lock(&DEVICE_SCAN) = Some((std::time::Instant::now(), list.clone()));
    list
}

/// The installed endpoints as cable-binding sees them.
fn scanned_seen() -> Option<Vec<crate::cables::Seen>> {
    let scanned = wasapi::devices().ok()?;
    Some(
        scanned
            .iter()
            .map(|(ep, _)| crate::cables::Seen {
                name: ep.name.clone(),
                flow: if ep.flow == Flow::Render { "render".into() } else { "capture".into() },
            })
            .collect(),
    )
}

/// Fill in any cable that still has no endpoint. Runs at startup and on an
/// explicit cable bind only; the devices poll is a read and must not write
/// cables.json behind the page's back.
fn bind_unbound_cables(app: &App) {
    let Some(seen) = scanned_seen() else {
        applog::warn("cables", "the device scan failed, so cable names were left as they were");
        return;
    };
    let mut cables = lock(&app.cables);
    let before = cables.clone();
    cables.prefer_etcher(&seen);
    if cables.list.iter().any(|c| c.bound.is_empty()) {
        cables.auto_bind(&seen);
    }
    if *cables != before {
        if let Err(e) = cables.save(&settings::dir().join("cables.json")) {
            applog::warn("cables", format!("couldn't save the cable bindings: {e}"));
        }
    }
}

fn devices(app: &App) -> Value {
    let s = app.session();
    let cue_dev = lock(&app.settings).cue_device.clone();
    let cue_norm = |d: &str| {
        let t = d.trim().to_lowercase();
        t.strip_prefix("device:").map(|x| x.trim().to_string()).unwrap_or(t)
    };
    // The cue (solo-listen) output counts as a user of its device, like a
    // strip does, so the device list's count stays honest. Render only.
    let cue_match = |name: &str, is_default: bool, render: bool| {
        let c = cue_norm(&cue_dev);
        render && !c.is_empty() && (c == cue_norm(name) || (c == "default" && is_default))
    };
    let scanned = device_scan();
    // A devices read never binds cables or writes cables.json any more:
    // that happens at startup and on an explicit bind (bind_unbound_cables).
    // One snapshot of the cables for the whole request.
    let cables_snapshot = lock(&app.cables).list.clone();
    let mut cable_names: HashMap<String, String> = HashMap::new();
    for c in &cables_snapshot {
        if !c.bound.is_empty() {
            cable_names.entry(c.bound.clone()).or_insert_with(|| c.name.clone());
        }
    }
    let cables_json = json!(cables_snapshot);
    let list: Vec<Value> = scanned
        .iter()
        .map(|d| {
            let ep = &d.ep;
            let mut users = s.users_of(&ep.name);
            if ep.is_default && ep.flow == Flow::Render && s.master.to.trim().eq_ignore_ascii_case("default") {
                users.insert(0, "Main".into());
            }
            if cue_match(&ep.name, ep.is_default, ep.flow == Flow::Render) {
                users.push("Cue".into());
            }
            let cable = cable_names.get(&ep.name).cloned();
            json!({
                "id": ep.id,
                "name": ep.name,
                "flow": if ep.flow == Flow::Render { "render" } else { "capture" },
                "default": ep.is_default,
                "channels": d.channels,
                "rate": d.rate,
                "used_by": users.len(),
                "users": users,
                "cable": cable,
                "etcher": ep.name.ends_with(" (Etcher Virtual Audio)"),
            })
        })
        .collect();
    let mut list = list;
    let mut paths = None;
    // The running ASIO driver: one input entry (tracks pick the pair below it)
    // and one output per stereo pair, named the way the session writes them.
    if let Some((drv, n_in, n_out, rate)) = crate::asio::running() {
        // What each of its channels is patched to, so the pickers name the real other end.
        let eps: Vec<crate::matrixmap::Endpoint> = scanned
            .iter()
            .map(|d| crate::matrixmap::Endpoint { name: &d.ep.name, render: d.ep.flow == Flow::Render })
            .collect();
        // Etcher's own routing graph names the channels when it knows this driver;
        // Matrix's XML is only the fallback for a driver the graph has never seen.
        paths = crate::matrixmap::from_graph(&drv, &s.routing).or_else(|| crate::matrixmap::current(&drv, &eps));
        let base = format!("asio:{drv}");
        if n_in > 0 {
            let users = s.users_of(&base);
            list.push(json!({ "id": base, "name": base, "flow": "capture", "default": false, "channels": n_in, "rate": rate, "used_by": users.len(), "users": users, "cable": null, "asio": true }));
        }
        for first in (1..n_out).step_by(2) {
            let name = format!("{base} {first}/{}", first + 1);
            let mut users = s.users_of(&name);
            if cue_match(&name, false, true) {
                users.push("Cue".into());
            }
            list.push(json!({ "id": name, "name": name, "flow": "render", "default": false, "channels": 2, "rate": rate, "used_by": users.len(), "users": users, "cable": null, "asio": true }));
        }
    }
    let asio_drivers: Vec<String> = crate::asio::drivers().into_iter().map(|d| d.name).collect();
    let asio_device = lock(&app.settings).asio_device.clone();
    json!({ "devices": list, "cables": cables_json, "paths": paths, "asio_drivers": asio_drivers, "asio_device": asio_device })
}

fn apps() -> Value {
    let mut sound: BTreeSet<String> = BTreeSet::new();
    if let Ok(s) = mixer::snapshot() {
        for d in &s.devices {
            for a in &d.apps {
                if a.key != "#system" {
                    sound.insert(a.key.clone());
                }
            }
        }
    }
    const SKIP: &[&str] = &[
        "system", "registry", "smss.exe", "csrss.exe", "wininit.exe", "services.exe", "lsass.exe", "svchost.exe",
        "fontdrvhost.exe", "dwm.exe", "winlogon.exe", "conhost.exe", "dllhost.exe", "sihost.exe", "taskhostw.exe",
        "runtimebroker.exe", "searchhost.exe", "startmenuexperiencehost.exe", "textinputhost.exe", "ctfmon.exe",
        "audiodg.exe", "wmiprvse.exe", "spoolsv.exe", "memory compression", "secure system", "system idle process",
        "cmd.exe", "powershell.exe", "pwsh.exe", "bash.exe", "sh.exe", "git.exe", "ssh.exe", "node.exe", "python.exe",
        "msedgewebview2.exe", "searchindexer.exe", "securityhealthservice.exe", "lsaiso.exe", "smartscreen.exe",
    ];
    let mut others: BTreeSet<String> = BTreeSet::new();
    let all = procs::list();
    procs::learn(&all);
    for p in &all {
        let k = p.exe.to_lowercase();
        if !sound.contains(&k) && !SKIP.contains(&k.as_str()) && k.ends_with(".exe") {
            others.insert(k);
        }
    }
    let item = |k: &String, s: bool| json!({ "exe": k, "name": procs::friendly(k), "sound": s });
    let list: Vec<Value> = sound.iter().map(|k| item(k, true)).chain(others.iter().map(|k| item(k, false))).collect();
    json!({ "apps": list })
}

// ---------------------------------------------------------------- effects

/// Each strip that uses an effects chain: (strip id, name, chain as written, on).
fn chain_users(s: &Session) -> Vec<(String, String, String, bool)> {
    let mut out: Vec<(String, String, String, bool)> = Vec::new();
    for t in &s.tracks {
        out.push((t.id.clone(), t.name.clone(), t.effects.clone(), !t.mute));
    }
    for r in &s.returns {
        out.push((r.id.clone(), r.name.clone(), r.effects.clone(), !r.mute));
    }
    out.push((MASTER.into(), "Main".into(), s.master.effects.clone(), !s.master.mute));
    out.retain(|u| !u.2.trim().is_empty());
    out
}

// Key feedback needs names, switches and parameters. Do not send editor
// state, presets or changing audio meters on every Stream Deck poll.
fn deck_fx_view(app: &App) -> Value {
    fn rows(effects: &[fx::EffectCfg]) -> Vec<Value> {
        effects.iter().map(|e| json!({
            "kind": e.kind, "name": e.name, "label": e.label, "uid": e.uid, "on": e.on,
            "params": e.params, "effects": rows(&e.effects)
        })).collect()
    }
    let bank = app.bank();
    let file = bank.snapshot();
    let chains: Vec<_> = file.chains.iter().map(|c| json!({"name": c.name, "effects": rows(&c.effects)})).collect();
    json!({"chains": chains, "kinds": catalogue::KINDS, "bypass": bank.bypass.load(Ordering::Relaxed), "muted": bank.muted.load(Ordering::Relaxed)})
}

fn fx_view(app: &App) -> Value {
    let bank = app.bank();
    let fx_rev = bank.version();
    let file = bank.snapshot();
    let s = app.session();
    let st = app.engine.status();
    // Which strips run each chain, and the loudest live meters among them.
    let mut used: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut live: serde_json::Map<String, Value> = serde_json::Map::new();
    for (id, name, chain, on) in chain_users(&s) {
        let key = file.chain(&chain).map(|c| c.name.clone()).unwrap_or(chain);
        if let Some(list) = used.entry(key.clone()).or_insert_with(|| json!([])).as_array_mut() {
            list.push(json!({ "route": name, "enabled": on }));
        }
        let Some(l) = st.live.strips.iter().find(|l| l.id == id).and_then(|l| l.fx.clone()) else { continue };
        let m = live.entry(key).or_insert_with(|| json!({ "input": 0.0, "output": 0.0, "reduction": [] }));
        let mx = |a: &Value, b: f32| a.as_f64().unwrap_or(0.0).max(b as f64);
        m["input"] = json!(mx(&m["input"], l.input));
        m["output"] = json!(mx(&m["output"], l.output));
        let old: Vec<f64> = m["reduction"].as_array().map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
        let red: Vec<f64> = l.reduction.iter().enumerate().map(|(j, v)| old.get(j).copied().unwrap_or(0.0).max(*v as f64)).collect();
        m["reduction"] = json!(red);
    }
    json!({
        "file": settings::effects_path().to_string_lossy(),
        "fx_rev": fx_rev,
        "kinds": catalogue::KINDS,
        "chains": file.chains,
        "presets": file.presets,
        "active": file.active,
        "bypass": bank.bypass.load(Ordering::Relaxed),
        "muted": bank.muted.load(Ordering::Relaxed),
        "running": st.running,
        "used": used,
        "live": live,
    })
}
/// Mark plugin steps the scans class as instruments, recursively, so MIDI
/// notes go to the synth and not to the first plug-in that happens to load.
fn stamp_instruments(effects: &mut [fx::EffectCfg], v3: &crate::vst3::scan::Cache, v2: &crate::vst2::scan::Cache) {
    for e in effects.iter_mut() {
        if e.is_plugin() {
            e.instrument = v3.find(&e.uid).is_some_and(|p| p.instrument);
        } else if e.is_vst2() {
            e.instrument = v2.find_path(&e.path).is_some_and(|f| f.instrument);
        }
        stamp_instruments(&mut e.effects, v3, v2);
    }
}

fn fx_chains(app: &App, b: Value) -> Out {
    let mut chains: Vec<fx::ChainCfg> = serde_json::from_value(b["chains"].clone()).map_err(|e| bad(format!("chains: {e}")))?;
    let (v3, v2) = (crate::vst3::scan::load_cache(), crate::vst2::scan::load_cache());
    for c in chains.iter_mut() {
        stamp_instruments(&mut c.effects, &v3, &v2);
    }
    app.bank()
        .update(|f| {
            f.chains = fx::keep_pinned(&f.chains, chains);
            Ok(())
        })
        .map_err(bad)?;
    Ok(fx_view(app))
}

/// One effect's switch or settings, by chain name and position (from 1).
/// `{chain, path}` where path is the step's place, counted from 0, one number
/// per level: `[2]` is the third step, `[2, 1]` the second step inside it.
/// Whether a preview of `fx` on `strip` may play, given the cue device.
fn preview_check(s: &Session, strip: &str, fx: &fx::EffectCfg, cue: &str) -> Result<(), (u16, String)> {
    let known = strip == MASTER || s.tracks.iter().any(|t| t.id == strip) || s.returns.iter().any(|r| r.id == strip) || s.groups.iter().any(|g| g.id == strip);
    if !known {
        return Err(bad("That track is gone. Pick another one and try again."));
    }
    if fx.is_group() {
        return Err(bad("Preview plays one effect at a time, not a rack."));
    }
    if fx.instrument {
        return Err(bad("Instruments preview after adding them to a MIDI track."));
    }
    fx::check_effects(fx::PREVIEW, std::slice::from_ref(fx), 0).map_err(bad)?;
    if cue.trim().is_empty() {
        return Err((409, "Set a cue output in Preferences first. Preview only plays in your headphones.".into()));
    }
    if session::cue_blocked(s, cue) {
        return Err((409, "Your cue output is also used by the mixer, so preview would go out with everything else. Pick another cue output in Preferences.".into()));
    }
    Ok(())
}

/// POST /app/preview/set {strip, effect}: try one browser effect on a strip,
/// heard only on the cue output. Nothing is saved.
fn preview_set(app: &App, b: Value) -> Out {
    let strip = b["strip"].as_str().ok_or_else(|| bad("strip missing"))?.to_string();
    let mut fx: fx::EffectCfg = serde_json::from_value(b["effect"].clone()).map_err(|e| bad(format!("effect: {e}")))?;
    stamp_instruments(std::slice::from_mut(&mut fx), &crate::vst3::scan::load_cache(), &crate::vst2::scan::load_cache());
    if !app.engine.is_running() {
        return Err((409, "Turn the mixer on first, then preview.".into()));
    }
    let cue = lock(&app.settings).cue_device.clone();
    preview_check(&app.session(), &strip, &fx, &cue)?;
    fx.on = true;
    app.engine.set_preview(Some(session::PreviewReq { strip, fx }));
    Ok(json!({"ok": true}))
}

/// The preview's own plug-in window.
fn preview_open(app: &App) -> Out {
    let p = app.engine.preview().ok_or_else(|| (409, "Nothing is being previewed.".to_string()))?;
    app.engine.preview_landed(Duration::from_secs(2));
    let r = if p.fx.is_vst2() {
        crate::vst2::live::open_preview(&p.fx.uid, &p.fx.path)
    } else if p.fx.is_plugin() {
        crate::vst3::live::open_preview(&p.fx.uid)
    } else {
        Err("Only plug-ins have a window of their own.".into())
    };
    r.map_err(|e| (409, e))
}

/// GET /app/preview/state: what is previewed and, for a plug-in, its settings
/// right now, so adding it to the track keeps what was dialled in.
fn preview_state(app: &App) -> Value {
    let Some(p) = app.engine.preview() else { return json!({"preview": null}) };
    let (mut state, mut ctrl, mut error) = (String::new(), String::new(), String::new());
    if p.fx.is_plugin() || p.fx.is_vst2() {
        app.engine.preview_landed(Duration::from_secs(2));
        let r = if p.fx.is_vst2() { crate::vst2::live::preview_state(&p.fx.uid, &p.fx.path).map(|s| (s, String::new())) } else { crate::vst3::live::preview_state(&p.fx.uid) };
        match r {
            Ok(v) => (state, ctrl) = v,
            Err(e) => error = e,
        }
    }
    json!({"preview": {"strip": p.strip, "kind": p.fx.kind, "name": p.fx.name}, "state": state, "ctrl": ctrl, "error": error})
}

fn plugin_step(b: &Value) -> Result<(String, Vec<usize>), (u16, String)> {
    let chain = b["chain"].as_str().ok_or_else(|| bad("chain missing"))?.to_string();
    let path: Vec<usize> = match &b["path"] {
        Value::Array(a) => a.iter().map(|v| v.as_u64().map(|n| n as usize)).collect::<Option<_>>().ok_or_else(|| bad("path must be a list of numbers"))?,
        Value::Number(n) => vec![n.as_u64().ok_or_else(|| bad("path must be a number"))? as usize],
        _ => return Err(bad("path missing (a list like [0, 2])")),
    };
    if path.is_empty() {
        return Err(bad("path is empty"));
    }
    Ok((chain, path))
}

/// What an effect is called on screen: its label, the plugin's name, or the
/// built-in effect's name.
fn effect_title(e: &fx::EffectCfg) -> String {
    if !e.label.is_empty() {
        e.label.clone()
    } else if e.is_plugin() || e.is_vst2() {
        e.name.clone()
    } else if e.is_group() {
        "Group".into()
    } else {
        catalogue::find(&e.kind).map(|k| k.name.to_string()).unwrap_or_else(|| e.kind.clone())
    }
}

/// The place of the first effect called `want` anywhere in a chain, groups
/// opened up. Your own labels win over effect and plugin names. A name
/// ending in " #2" means the second one with that name, top to bottom.
pub fn find_effect(effects: &[fx::EffectCfg], want: &str) -> Option<Vec<usize>> {
    fn walk(es: &[fx::EffectCfg], at: &mut Vec<usize>, hit: &dyn Fn(&fx::EffectCfg) -> bool, left: &mut usize) -> Option<Vec<usize>> {
        for (i, e) in es.iter().enumerate() {
            at.push(i);
            if hit(e) {
                if *left <= 1 {
                    return Some(at.clone());
                }
                *left -= 1;
            }
            if let Some(p) = walk(&e.effects, at, hit, left) {
                return Some(p);
            }
            at.pop();
        }
        None
    }
    let w = want.trim();
    let (w, nth) = match w.rsplit_once('#') {
        Some((name, n)) if !name.trim().is_empty() => match n.trim().parse::<usize>() {
            Ok(n) if n > 0 => (name.trim(), n),
            _ => (w, 1),
        },
        _ => (w, 1),
    };
    walk(effects, &mut Vec::new(), &|e| e.label.trim().eq_ignore_ascii_case(w), &mut { nth })
        .or_else(|| walk(effects, &mut Vec::new(), &|e| e.label.is_empty() && (effect_title(e).eq_ignore_ascii_case(w) || e.kind.eq_ignore_ascii_case(w)), &mut { nth }))
}

/// A queued control can arrive after a rack move. Resolve the original
/// step while the bank is locked and never fall back to another copy.
fn step_path(effects: &[fx::EffectCfg], id: &str) -> Option<Vec<usize>> {
    for (i, effect) in effects.iter().enumerate() {
        if effect.id == id {
            return Some(vec![i]);
        }
        if let Some(mut path) = step_path(&effect.effects, id) {
            path.insert(0, i);
            return Some(path);
        }
    }
    None
}

/// Where the effect a request names sits: `number` (1 is the first step),
/// `path` (from 0, one number per group level) or `effect` (its name).
fn effect_place(c: &fx::ChainCfg, b: &Value) -> Result<Vec<usize>, String> {
    if let Some(step) = b.get("step_id") {
        let id = step.as_str().filter(|s| !s.is_empty()).ok_or("invalid effect ID")?;
        return step_path(&c.effects, id).ok_or_else(|| "This effect was removed.".into());
    }
    if let Some(n) = b["number"].as_u64() {
        let i = (n as usize).checked_sub(1).filter(|i| *i < c.effects.len()).ok_or_else(|| format!("\"{}\" has {} effects", c.name, c.effects.len()))?;
        return Ok(vec![i]);
    }
    if !b["path"].is_null() {
        return plugin_step(b).map(|(_, p)| p).map_err(|e| e.1);
    }
    let want = b["effect"].as_str().ok_or("say which effect: effect (its name), number or path")?;
    find_effect(&c.effects, want).ok_or_else(|| format!("\"{}\" has no effect called \"{want}\"", c.name))
}

/// Turn a rack's macro knobs: `{"macro1": number | "toggle" | "+0.1"}`, the
/// same shape as any device's settings, so a learned MIDI knob or a key works
/// on them as it is.
fn turn_macros(rack: &mut fx::EffectCfg, name: &str, ps: &serde_json::Map<String, Value>, said: &mut Vec<String>) -> Result<(), String> {
    for (id, v) in ps {
        let n = id.strip_prefix("macro").and_then(|n| n.parse::<usize>().ok()).and_then(|n| n.checked_sub(1));
        let m = n.and_then(|n| rack.macros.get_mut(n)).ok_or_else(|| format!("{name} has no macro called \"{id}\""))?;
        let to = match v {
            Value::String(t) if t == "toggle" => if m.value >= 0.5 { 0.0 } else { 1.0 },
            Value::String(t) if t.starts_with('+') || t.starts_with('-') => {
                m.value + t.parse::<f32>().map_err(|_| format!("{name} \"{id}\": \"{t}\" is not a step like +0.1"))?
            }
            _ => v.as_f64().ok_or_else(|| format!("{name} \"{id}\" needs 0 to 1, \"toggle\" or a step like \"+0.1\""))? as f32,
        };
        if !to.is_finite() {
            return Err(format!("{name} \"{id}\" is not a number"));
        }
        m.value = to.clamp(0.0, 1.0);
        said.push(format!("{name} {} {:.2}", if m.name.is_empty() { id } else { &m.name }, m.value));
    }
    Ok(())
}

/// The Looper's three transport buttons move together, the way Ableton's
/// do: Record on an empty loop records and on a loop layers on top, pressed
/// again it plays; Overdub while recording closes the take and layers
/// straight on; Play always plays (never pauses); Play off stops.
fn looper_press(ps: &mut std::collections::BTreeMap<String, f32>, id: &str, on: bool) {
    let overdub = ps.get("overdub").copied().unwrap_or(0.0) >= 0.5;
    let (record, overdub, play) = match (id, on) {
        ("capture", true) if overdub => (false, false, true),
        ("capture", true) => (true, false, true),
        ("overdub", true) => (false, true, true),
        ("play", false) => (false, false, false),
        _ => (false, false, true),
    };
    for (k, v) in [("capture", record), ("overdub", overdub), ("play", play)] {
        ps.insert(k.to_string(), if v { 1.0 } else { 0.0 });
    }
}

/// The value a plug-in knob held in a saved effects file, if it had one
/// (walking effects immutably, since `fx::effect_at` needs a mutable chain).
fn saved_param(f: &FxFile, chain: &str, place: &[usize], uid: &str, id: &str) -> Option<f32> {
    let c = f.chains.iter().find(|c| c.name.eq_ignore_ascii_case(chain))?;
    let mut effects: &[fx::EffectCfg] = &c.effects;
    let mut found: Option<&fx::EffectCfg> = None;
    for (depth, &i) in place.iter().enumerate() {
        let e = effects.get(i)?;
        if depth + 1 == place.len() {
            found = Some(e);
        }
        effects = &e.effects;
    }
    let e = found?;
    if e.uid == uid {
        e.params.get(id).copied()
    } else {
        None
    }
}

/// Switch one effect (or a group or plugin) on, off or over, and change its
/// settings. `{chain, effect|number|path, on: true|false|"toggle", params:
/// {id: number | "toggle" | "+1" | "-1"}}`. `effects: [names]` switches
/// several together: toggled, they all go off if any was on. A compressor
/// or gate also takes `sc_src` (a strip id, empty for itself) and `sc_post`
/// (true listens after that strip's fader, false before its effects).
fn fx_effect(app: &App, b: Value) -> Out {
    let chain = b["chain"].as_str().ok_or_else(|| bad("chain missing"))?.to_string();
    let mut said = Vec::new();
    let mut fire: Vec<(Vec<usize>, String, f32)> = Vec::new();
    let mut knobs: Vec<(Vec<usize>, String, String, Option<f64>)> = Vec::new();
    // Optional per-effect sequence number, like session/set's: a throttled
    // knob post that lands after a newer one is dropped inside the update.
    let seq = match b.get("seq") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_u64().ok_or_else(|| bad("seq must be a whole number"))?),
    };
    let mut stale = false;
    // Plug-in scan caches, loaded only if a plug-in step is touched below.
    let mut v3c: Option<crate::vst3::scan::Cache> = None;
    let mut v2c: Option<crate::vst2::scan::Cache> = None;
    app.bank()
        .update(|f| {
            let c = f.chains.iter_mut().find(|c| c.name.eq_ignore_ascii_case(&chain)).ok_or_else(|| format!("no chain called \"{chain}\""))?;
            let places: Vec<Vec<usize>> = match b["effects"].as_array() {
                Some(list) => list
                    .iter()
                    .map(|v| {
                        let w = v.as_str().ok_or("effects must be a list of names")?;
                        find_effect(&c.effects, w).ok_or_else(|| format!("\"{}\" has no effect called \"{w}\"", c.name))
                    })
                    .collect::<Result<_, String>>()?,
                None => vec![effect_place(c, &b)?],
            };
            let any_on = places.iter().any(|p| fx::effect_at(c, p).map(|e| e.on).unwrap_or(false));
            let seq_key = format!(
                "fx:{}:{}",
                chain,
                places.iter().map(|p| p.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(".")).collect::<Vec<_>>().join(",")
            );
            if let Some(n) = seq {
                if !seq_fresh(&lock(&app.set_seq), &seq_key, n) {
                    stale = true;
                    return Ok(());
                }
            }
            for place in &places {
                let e = fx::effect_at(c, place).ok_or("that effect is gone")?;
                if e.is_plugin() {
                    let c3 = v3c.get_or_insert_with(crate::vst3::scan::load_cache);
                    e.instrument = c3.find(&e.uid).is_some_and(|p| p.instrument);
                } else if e.is_vst2() {
                    let c2 = v2c.get_or_insert_with(crate::vst2::scan::load_cache);
                    e.instrument = c2.find_path(&e.path).is_some_and(|f| f.instrument);
                }
                let name = effect_title(e);
                match &b["on"] {
                    Value::String(t) if t == "toggle" => e.on = if places.len() > 1 { !any_on } else { !e.on },
                    Value::Bool(on) => e.on = *on,
                    _ => {}
                }
                // The sidechain pick (compressor/gate only; the file check in
                // `update` refuses it anywhere else). Any id is kept as-is:
                // a deleted strip just falls back to the effect's own sound.
                if let Some(src) = b["sc_src"].as_str() {
                    e.sc_src = src.trim().to_string();
                    said.push(format!("{name} listens to {}", if e.sc_src.is_empty() { "itself".to_string() } else { e.sc_src.clone() }));
                }
                if let Some(post) = b["sc_post"].as_bool() {
                    e.sc_post = post;
                }
                if let (Some(ps), true) = (b["params"].as_object(), e.is_plugin()) {
                    // A plugin's own setting, by the name it shows ("Play").
                    for (id, v) in ps {
                        let to = match v {
                            Value::String(t) if t == "toggle" => None,
                            _ => Some(v.as_f64().ok_or_else(|| format!("{name} \"{id}\" needs 0 to 1 or \"toggle\""))?.clamp(0.0, 1.0)),
                        };
                        knobs.push((place.clone(), e.uid.clone(), id.clone(), to));
                    }
                } else if let Some(ps) = b["params"].as_object() {
                    if e.is_group() {
                        turn_macros(e, &name, ps, &mut said)?;
                        continue;
                    }
                    if e.is_vst2() {
                        return Err(format!("{name} keeps its settings inside; only on and off can change here"));
                    }
                    let k = catalogue::find(&e.kind).ok_or("unknown effect")?;
                    for (id, v) in ps {
                        let p = k.params.iter().find(|p| p.id == id).ok_or_else(|| format!("{name} has no setting called \"{id}\""))?;
                        let now = e.params.get(id).copied().unwrap_or(p.def);
                        let v = match v {
                            // Ableton's Play button only ever plays; Stop is its own button.
                            Value::String(t) if t == "toggle" && e.kind == "looper" && id == "play" => 1.0,
                            Value::String(t) if t == "toggle" => if now >= 0.5 { 0.0 } else { 1.0 },
                            Value::String(t) if t.starts_with('+') || t.starts_with('-') => {
                                now + t.parse::<f32>().map_err(|_| format!("{name} \"{id}\": \"{t}\" is not a step like +1"))?
                            }
                            _ => v.as_f64().ok_or_else(|| format!("{name} \"{id}\" needs a number, \"toggle\" or a step like \"+1\""))? as f32,
                        };
                        let v = p.clamp(v);
                        if e.kind == "looper" && matches!(id.as_str(), "capture" | "overdub" | "play") {
                            looper_press(&mut e.params, id, v >= 0.5);
                        } else {
                            e.params.insert(id.clone(), v);
                        }
                        if fx::MOMENTARY.contains(&id.as_str()) && v >= 0.5 && p.kind == "switch" {
                            fire.push((place.clone(), id.clone(), v));
                        }
                        said.push(format!("{name} {} {}", p.label.to_lowercase(), v));
                    }
                }
                said.push(format!("{name} {}", if e.on { "on" } else { "off" }));
            }
            if let Some(n) = seq {
                lock(&app.set_seq).insert(seq_key, n);
            }
            Ok(())
        })
        .map_err(bad)?;
    if !fire.is_empty() && !stale {
        // Long enough that the audio thread has seen the on state (its buffer
        // is at most 100 ms) before the off lands.
        std::thread::sleep(std::time::Duration::from_millis(150));
        app.bank()
            .update(|f| {
                let c = f.chains.iter_mut().find(|c| c.name.eq_ignore_ascii_case(&chain)).ok_or("chain gone")?;
                for (place, id, value) in &fire {
                    if let Some(e) = fx::effect_at(c, place) {
                        // Only clear the value this very call set. An edit that
                        // landed during the wait holds a different value and
                        // is left alone instead of being clobbered.
                        if e.params.get(id).copied() == Some(*value) {
                            e.params.insert(id.clone(), 0.0);
                        }
                    }
                }
                Ok(())
            })
            .map_err(bad)?;
    }
    if stale {
        // Dropped as out of date: answer with the effects as they stand.
        return Ok(fx_view(app));
    }
    if !knobs.is_empty() {
        // Set every knob on the plug-in first, then save the file once. On a
        // failure the knobs that landed are put back to their saved values
        // (best effort) and the reply says what actually happened, instead
        // of half the knobs landing silently under an error.
        let before = app.bank().snapshot();
        let mut applied: Vec<(Vec<usize>, String, String, f32)> = Vec::new();
        let mut failure: Option<String> = None;
        for (place, uid, id, to) in &knobs {
            match crate::vst3::live::set_param(&chain, place, uid, id, *to) {
                Ok(v) => {
                    let v = v as f32;
                    applied.push((place.clone(), uid.clone(), id.clone(), v));
                    said.push(format!("{} {} {v}", id, if v >= 0.5 { "on" } else { "off" }));
                }
                Err(e) => {
                    failure = Some(format!("{id}: {e}"));
                    break;
                }
            }
        }
        // What to save: rolled-back knobs go back to their saved value; any
        // that could not be rolled back keep the value now live in the
        // plug-in, so file and sound agree.
        let mut persist: Vec<(Vec<usize>, String, f32)> = Vec::new();
        let mut rolled_back = 0usize;
        for (place, uid, id, v) in &applied {
            let saved = saved_param(&before, &chain, place, uid, id).unwrap_or(*v);
            let mut value = *v;
            if failure.is_some() && crate::vst3::live::set_param(&chain, place, uid, id, Some(saved as f64)).is_ok() {
                value = saved;
                rolled_back += 1;
            }
            persist.push((place.clone(), id.clone(), value));
        }
        // Kept with the step so keys light up right and a restart keeps it.
        app.bank()
            .update(|f| {
                let c = f.chains.iter_mut().find(|c| c.name.eq_ignore_ascii_case(&chain)).ok_or("chain gone")?;
                for (place, id, v) in &persist {
                    if let Some(e) = fx::effect_at(c, place) {
                        e.params.insert(id.clone(), *v);
                    }
                }
                Ok(())
            })
            .map_err(bad)?;
        if let Some(fail) = failure {
            return Err(bad(format!(
                "the plug-in refused {fail}. {rolled_back} of {} setting(s) were put back; the rest kept their new value",
                applied.len()
            )));
        }
    }
    applog::info("effects", said.join(", "));
    Ok(fx_view(app))
}

fn fx_flag(app: &App, b: Value, bypass: bool) -> Out {
    let bank = app.bank();
    let flag = if bypass { &bank.bypass } else { &bank.muted };
    // Left out (the page calls these with {}), flip; present but not a bool
    // is refused instead of also flipping.
    let on = match &b["on"] {
        Value::Bool(v) => *v,
        Value::Null => !flag.load(Ordering::Relaxed),
        _ => return Err(bad("on must be true or false (or left out to flip)")),
    };
    flag.store(on, Ordering::Relaxed);
    applog::info(
        "effects",
        match (bypass, on) {
            (true, true) => "every effect bypassed",
            (true, false) => "effects back on",
            (false, true) => "voice muted",
            (false, false) => "voice unmuted",
        },
    );
    Ok(fx_view(app))
}

fn preset_apply(app: &App, b: Value) -> Out {
    let key = b["key"].as_str().ok_or_else(|| bad("key missing (A to E)"))?.to_uppercase();
    let file = app.bank().snapshot();
    let mut p = file.presets.iter().find(|p| p.key == key).cloned().ok_or_else(|| bad(format!("no preset {key}")))?;
    let (v3, v2) = (crate::vst3::scan::load_cache(), crate::vst2::scan::load_cache());
    for c in p.chains.iter_mut() {
        stamp_instruments(&mut c.effects, &v3, &v2);
    }
    // The effects half (whose undo record arrives through the bank watcher)
    // and the tracks half are one user action: group them into one undo
    // step, however long the halves take to land. Do not also record with
    // both_changed, or the action would be counted twice.
    lock(&app.history).begin_group();
    if let Err(e) = app.bank().update(|f| {
        if !p.chains.is_empty() {
            f.chains = fx::keep_pinned(&f.chains, p.chains.clone());
        }
        f.active = p.key.clone();
        Ok(())
    }) {
        lock(&app.history).cancel_group();
        return Err(bad(e));
    }
    if let Some(map) = &p.routes {
        // Which strips are on, by name. Names the session no longer has are
        // skipped.
        let r = app.edit(|s| {
            for (name, &on) in map {
                if let Some(id) = s.resolve(name) {
                    let mut ch = serde_json::Map::new();
                    ch.insert("mute".into(), json!(!on));
                    s.set(&id, &ch)?;
                }
            }
            Ok(())
        });
        if let Err((_, e)) = r {
            // The preset itself is on (and stays undoable on its own), but
            // the tracks are not switched. Say so as an error the caller
            // will show, not a success note the effects page never displays.
            lock(&app.history).commit_group();
            applog::warn("presets", format!("preset {} ({}) is on, but its tracks couldn't be switched: {e}", p.key, p.name));
            return Err((409, format!("preset {} ({}) is on, but the tracks couldn't be switched: {e}", p.key, p.name)));
        }
    }
    lock(&app.history).commit_group();
    applog::info("presets", format!("preset {} ({}) on", p.key, p.name));
    let mut v = fx_view(app);
    v["message"] = json!(format!("{} is on.", p.name));
    Ok(v)
}

/// Save the current chains (and, if asked, which strips are on) into a preset.
fn preset_save(app: &App, b: Value) -> Out {
    let key = b["key"].as_str().ok_or_else(|| bad("key missing (A to E)"))?.to_uppercase();
    let routes = if b["routes"].as_bool().unwrap_or(false) {
        let s = app.session();
        Some(s.tracks.iter().map(|t| (t.name.clone(), !t.mute)).chain(s.returns.iter().map(|r| (r.name.clone(), !r.mute))).collect())
    } else {
        None
    };
    app.bank()
        .update(|f: &mut FxFile| {
            let chains = f.chains.clone();
            let p = match f.presets.iter_mut().find(|p| p.key == key) {
                Some(p) => p,
                None => {
                    if !fx::PRESET_KEYS.contains(&key.as_str()) {
                        return Err("presets are A to E".into());
                    }
                    f.presets.push(fx::Preset { key: key.clone(), name: format!("Preset {key}"), about: String::new(), chains: Vec::new(), routes: None });
                    f.presets.sort_by(|a, b| a.key.cmp(&b.key));
                    f.presets.iter_mut().find(|p| p.key == key).ok_or("the preset just saved is missing")?
                }
            };
            if let Some(n) = b["name"].as_str().map(str::trim).filter(|n| !n.is_empty()) {
                p.name = n.chars().take(40).collect();
            }
            if let Some(a) = b["about"].as_str() {
                p.about = a.trim().chars().take(120).collect();
            }
            p.chains = chains;
            p.routes = routes;
            f.active = key.clone();
            Ok(())
        })
        .map_err(bad)?;
    applog::info("presets", format!("saved preset {key}"));
    Ok(fx_view(app))
}
fn check(id: &str, title: &str, grade: &str, detail: impl Into<String>) -> Value {
    json!({ "id": id, "title": title, "grade": grade, "detail": detail.into() })
}

fn some(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn health(app: &App) -> Value {
    let eps = wasapi::endpoints().unwrap_or_default();
    let mut out = Vec::new();
    let quantum = eps.iter().filter(|e| e.name.contains("Quantum ES")).count();
    out.push(if quantum > 0 {
        check("interface", "Audio interface", "ok", format!("Quantum ES 2 connected, {quantum} channel pairs seen"))
    } else {
        check("interface", "Audio interface", "bad", "The Quantum ES 2 isn't showing up. Check its cable and power.")
    });
    let s = app.session();
    out.push(check(
        "file",
        "Mixer session",
        "ok",
        format!("{} tracks, {} returns, {} playing", s.tracks.len(), s.returns.len(), s.tracks.iter().filter(|t| !t.mute && t.from.is_some()).count()),
    ));
    // Devices the session names that aren't plugged in.
    // ASIO names ("asio:VB-Matrix VASIO-32 3/4") are present when that driver is
    // installed; while it runs, the channels must also exist on it.
    let asio_drivers = crate::asio::drivers();
    let asio_live = crate::asio::running();
    let has_asio = |name: &str, flow: Option<Flow>| {
        let Some(rest) = crate::asio::strip(name) else { return false };
        let (drv, ch) = crate::asio::split_channels(rest);
        match &asio_live {
            Some((live, n_in, n_out, _)) if live.eq_ignore_ascii_case(drv) => ch.map_or(true, |(first, n)| {
                let top = first + n;
                match flow {
                    Some(Flow::Render) => top <= *n_out,
                    Some(Flow::Capture) => top <= *n_in,
                    None => top <= (*n_in).max(*n_out),
                }
            }),
            _ => asio_drivers.iter().any(|d| d.name.eq_ignore_ascii_case(drv)),
        }
    };
    let own = crate::vdev::Store::load(&crate::vdev::store_path());
    let ours = crate::own::devices();
    use etcher_devhost::Kind as Side;
    let label = |name: &str| -> String {
        match name.strip_prefix("etcher:") {
            Some(key) => [Side::Playback, Side::Recording]
                .iter()
                .find_map(|side| s.name_of(crate::own::id(key, *side)?))
                .or_else(|| own.assigned.get(key).map(|a| a.name.clone()))
                .unwrap_or_else(|| "Etcher device".into()),
            None => name.into(),
        }
    };
    let has = |name: &str, flow: Option<Flow>| {
        if crate::asio::is_asio(name) {
            return has_asio(name, flow);
        }
        if let Some(key) = name.strip_prefix("etcher:") {
            let side = if flow == Some(Flow::Render) { Side::Recording } else { Side::Playback };
            if let Some(serial) = crate::own::id(key, side).map(|id| etcher_devhost::serial(id, side)) {
                if ours.iter().any(|d| d.0 == serial) {
                    return true;
                }
            }
            let Some(a) = own.assigned.get(key) else { return false };
            let id = match (flow, a.kind) {
                (Some(Flow::Render), crate::vdev::Kind::Input) => Some((Flow::Capture, a.endpoint.as_str())),
                (None, crate::vdev::Kind::Output) => Some((Flow::Render, a.endpoint.as_str())),
                _ => None,
            };
            return id.is_some_and(|(f, id)| eps.iter().any(|e| e.flow == f && e.id == id));
        }
        eps.iter().any(|e| flow.map_or(true, |f| e.flow == f) && names_match(&e.name, name))
    };
    let mut missing: Vec<String> = Vec::new();
    for d in s.outputs() {
        if !d.eq_ignore_ascii_case("default") && !has(&d, Some(Flow::Render)) {
            missing.push(format!("no playing device called \"{}\"", label(&d)));
        }
    }
    for t in s.tracks.iter().filter(|t| !t.mute) {
        if let Some(SourceSpec::Device { device }) = &t.from {
            if !has(device, None) {
                missing.push(format!("{} listens to \"{}\", which isn't there", t.name, label(device)));
            }
        }
    }
    out.push(if missing.is_empty() {
        check("devices", "Devices", "ok", "Every device the mixer uses is plugged in")
    } else {
        check("devices", "Devices", "bad", missing.join(". "))
    });
    let running = procs::list();
    let closed: Vec<String> = s
        .tracks
        .iter()
        .filter(|t| !t.mute)
        .filter_map(|t| match &t.from {
            Some(SourceSpec::Process { process }) if procs::root_in(&running, process).is_none() => Some(procs::friendly(process)),
            _ => None,
        })
        .collect();
    if !closed.is_empty() {
        out.push(check("apps", "Apps not open", "info", format!("{} will join when opened", closed.join(", "))));
    }
    let st = app.engine.status();
    out.push(match (st.running, &st.error) {
        (true, _) => check("routing", "Mixer", "ok", format!("On for {}", ago(st.since_s))),
        (false, Some(e)) => check("routing", "Mixer", "bad", format!("Stopped with an error: {e}")),
        (false, None) => check("routing", "Mixer", "warn", "Off. Turn it on at the top of the Mixer page."),
    });
    let errs: Vec<String> = st
        .live
        .strips
        .iter()
        .filter(|l| l.state == "error")
        .map(|l| format!("{}: {}", s.name_of(&l.id).unwrap_or_else(|| l.id.clone()), l.detail))
        .chain(st.live.ports.iter().filter(|p| p.state == "error").map(|p| format!("{}: {}", p.name, p.detail)))
        .collect();
    if !errs.is_empty() {
        out.push(check("routes-err", "Tracks with errors", "bad", errs.join(". ")));
    }
    let bank = app.bank();
    let file = bank.snapshot();
    let users = chain_users(&s);
    let missing: Vec<String> = users.iter().filter(|u| file.chain(&u.2).is_none()).map(|u| format!("{} asks for \"{}\"", u.1, u.2)).collect();
    out.push(if !missing.is_empty() {
        check("fx", "Effects", "bad", format!("No chain by that name: {}. Those tracks play without effects.", missing.join(", ")))
    } else if users.is_empty() {
        check("fx", "Effects", "info", format!("{} chains ready. No track uses one yet; pick one on a track's strip.", file.chains.len()))
    } else {
        check("fx", "Effects", "ok", format!("{}, used by {}", some(file.chains.len(), "chain"), some(users.len(), "strip")))
    });
    let failed = crate::vst3::live::failed_names();
    if !failed.is_empty() {
        out.push(check("plugins", "Plug-ins passing sound through", "bad",
            format!("{} failed. Switch each affected device off and back on to retry.", failed.join(", "))));
    }
    let st = app.engine.status();
    let lost = st.live.glitches.total() as usize;
    if st.running && lost > 0 {
        let each_hour = lost as f64 * 3600.0 / st.since_s.max(3600) as f64;
        out.push(check("dropouts", "Dropouts", if each_hour > 10.0 { "warn" } else { "info" },
            format!("{} in the last {}. Each one can be heard as a click.", some(lost, "dropout"), ago(st.since_s))));
    }
    if bank.bypass.load(Ordering::Relaxed) {
        out.push(check("bypass", "Effects bypassed", "warn", "Every chain is passing sound through untouched."));
    }
    if bank.muted.load(Ordering::Relaxed) {
        out.push(check("muted", "Voice muted", "warn", "Every strip with an effects chain is silent. Unmute on the Effects page."));
    }
    if app.engine.recording() {
        out.push(check("rec", "Recording", "info", "Armed strips are being written to the Recordings folder."));
    }
    let own = ours.len() + eps.iter().filter(|e| e.name.contains(crate::vdev::DEVICE)).count();
    out.push(if own > 0 {
        check("vdev", "Virtual devices", "ok", format!("{own} Etcher virtual device ends are installed for routing between apps."))
    } else {
        check("vdev", "Virtual devices", "info", "Etcher's own virtual devices are not installed. Real devices still work.")
    });
    json!({ "checks": out })
}

fn ago(s: u64) -> String {
    match s {
        0..=59 => format!("{s} s"),
        60..=3599 => format!("{} min", s / 60),
        _ => format!("{} h {} min", s / 3600, (s % 3600) / 60),
    }
}

/// The channel routing graph: every port and crosspoint, field names as saved.
fn graph_view(app: &App) -> Value {
    let g = app.session().routing;
    json!({
        "inputs": g.inputs,
        "outputs": g.outputs,
        "crosspoints": g.crosspoints,
        "rev": app.rev.load(Ordering::Relaxed),
        "sig": graph_sig(&g),
        "session_unsaved": app.session_unsaved(),
    })
}

const GRAPH_STALE: &str = "The routing changed somewhere else a moment ago. The grid has been refreshed, so try again.";

/// A short fingerprint of the routing graph. The page sends back the one it
/// loaded, so a save built from an old copy cannot wipe a newer change.
fn graph_sig(g: &crate::routing_graph::RoutingGraph) -> String {
    use std::hash::Hasher;
    let mut h = Fnv::new();
    h.write(serde_json::to_string(g).unwrap_or_default().as_bytes());
    format!("{:016x}", h.finish())
}

/// Whether a point's two ends are ports in the graph, at channels they have.
fn check_graph_ends(g: &crate::routing_graph::RoutingGraph, from: &str, from_channel: u16, to: &str, to_channel: u16) -> Result<(), String> {
    let inp = g.inputs.iter().find(|p| p.id == from).ok_or_else(|| format!("no input port called \"{from}\""))?;
    if !(1..=inp.channels).contains(&from_channel) {
        return Err(format!("input \"{}\" has channels 1 to {}", inp.name, inp.channels));
    }
    let out = g.outputs.iter().find(|p| p.id == to).ok_or_else(|| format!("no output port called \"{to}\""))?;
    if !(1..=out.channels).contains(&to_channel) {
        return Err(format!("output \"{}\" has channels 1 to {}", out.name, out.channels));
    }
    Ok(())
}

/// Replace the whole graph. An empty body is refused: every graph field
/// defaults, so `{}` would wipe the grid. A `base` fingerprint, when sent,
/// is checked and a stale one answered 409.
fn graph_put(app: &App, mut b: Value) -> Out {
    if !has_all_keys(&b, &["inputs", "outputs", "crosspoints"]) {
        return Err(bad("send the whole routing graph (its inputs, outputs and crosspoints)"));
    }
    let base = b.as_object_mut().and_then(|o| o.remove("base")).and_then(|v| v.as_str().map(str::to_owned));
    let g: crate::routing_graph::RoutingGraph = serde_json::from_value(b).map_err(|e| bad(format!("graph: {e}")))?;
    let (ports, points) = (g.inputs.len() + g.outputs.len(), g.crosspoints.len());
    app.edit(|s| {
        if base.as_deref().is_some_and(|b| b != graph_sig(&s.routing)) {
            return Err(GRAPH_STALE.into());
        }
        s.routing = g;
        Ok(())
    })
    .map_err(|(c, e)| (if e == GRAPH_STALE { 409 } else { c }, e))?;
    applog::info("routing", format!("routing graph replaced: {ports} ports, {points} crosspoints"));
    Ok(graph_view(app))
}

#[derive(serde::Deserialize)]
struct PointReq {
    #[serde(default)]
    id: Option<String>,
    from: String,
    from_channel: u16,
    to: String,
    to_channel: u16,
    #[serde(default)]
    gain: Option<f32>,
    #[serde(default)]
    muted: Option<bool>,
    #[serde(default)]
    phase_invert: Option<bool>,
    #[serde(default, alias = "remove")]
    /// True removes the crosspoint.
    clear: bool,
    /// The graph fingerprint this point was picked from, when the caller has
    /// one; a stale one is refused instead of last-write-winning.
    #[serde(default)]
    base: Option<String>,
}

/// Set or clear one crosspoint, found by its two ends.
fn graph_point(app: &App, b: Value) -> Out {
    let p: PointReq = serde_json::from_value(b).map_err(|e| bad(format!("crosspoint: {e}")))?;
    let same = |x: &crate::routing_graph::Crosspoint| x.from == p.from && x.from_channel == p.from_channel && x.to == p.to && x.to_channel == p.to_channel;
    let found = app.edit(|s| {
        if let Some(base) = &p.base {
            if base != &graph_sig(&s.routing) {
                return Err(GRAPH_STALE.into());
            }
        }
        if !p.clear {
            check_graph_ends(&s.routing, &p.from, p.from_channel, &p.to, p.to_channel)?;
        }
        let g = &mut s.routing;
        if p.clear {
            let before = g.crosspoints.len();
            g.crosspoints.retain(|x| !same(x));
            return Ok(before != g.crosspoints.len());
        }
        match g.crosspoints.iter_mut().find(|x| same(x)) {
            Some(x) => {
                x.gain = p.gain.unwrap_or(x.gain);
                x.muted = p.muted.unwrap_or(x.muted);
                x.phase_invert = p.phase_invert.unwrap_or(x.phase_invert);
            }
            None => g.crosspoints.push(crate::routing_graph::Crosspoint {
                id: p.id.clone().unwrap_or_else(|| format!("{}.{}>{}.{}", p.from, p.from_channel, p.to, p.to_channel)),
                from: p.from.clone(),
                from_channel: p.from_channel,
                to: p.to.clone(),
                to_channel: p.to_channel,
                gain: p.gain.unwrap_or(1.0),
                muted: p.muted.unwrap_or(false),
                phase_invert: p.phase_invert.unwrap_or(false),
            }),
        }
        Ok(true)
    })
    .map_err(|(c, e)| (if e == GRAPH_STALE { 409 } else { c }, e))?;
    let mut v = graph_view(app);
    v["point"] = app.session().routing.crosspoints.into_iter().find(|x| same(x)).map(|x| json!(x)).unwrap_or(Value::Null);
    v["changed"] = json!(found);
    Ok(v)
}

/// Bring in the routing from Matrix's own settings file. Every form is a
/// look first: the body is {"apply": false} (or no apply at all) for a look
/// without changing anything, or {"apply": true} to make the graph. Raw XML
/// (or {"xml": ...}) is also accepted for a file the caller already has;
/// raw XML carries no flag, so it is always a look, and sending it again as
/// {"xml": ..., "apply": true} brings it in. An optional "base" fingerprint
/// is checked the same way as on the graph PUT. The page cannot read files,
/// so this endpoint reads Matrix's export itself, from %APPDATA%, like the
/// device-name map does.
fn graph_import(app: &App, raw: &[u8]) -> Out {
    let text = String::from_utf8_lossy(raw);
    let t = text.trim_start_matches('\u{feff}').trim();
    // What to import: Matrix's settings file, or XML sent to us.
    let (xml, apply, base, raw_xml) = if t.starts_with('<') {
        (t.to_string(), false, None, true)
    } else {
        let v: Value = serde_json::from_str(t).map_err(|e| bad(format!("send {{\"apply\": true or false}}: {e}")))?;
        let apply = v["apply"].as_bool().unwrap_or(false);
        let base = v["base"].as_str().map(str::to_string);
        if let Some(x) = v["xml"].as_str() {
            (x.to_string(), apply, base, false)
        } else {
            let path = std::env::var_os("APPDATA")
                .map(|p| std::path::Path::new(&p).join("VBAudioMatrixCoconut_Default.xml"))
                .ok_or_else(|| bad("no APPDATA folder, so Matrix's settings file cannot be found"))?;
            let xml = std::fs::read_to_string(&path).map_err(|e| {
                bad(format!("could not read Matrix's settings file ({}): {e}", path.display()))
            })?;
            (xml, apply, base, false)
        }
    };
    let im = crate::matrix_import::import(&xml).map_err(bad)?;
    let points = im.graph.crosspoints.len();
    let unmapped = im.unmapped.clone();
    let warnings = im.warnings.clone();
    if apply {
        let graph = im.graph.clone();
        app.edit(|s| {
            if let Some(base) = &base {
                if base != &graph_sig(&s.routing) {
                    return Err(GRAPH_STALE.into());
                }
            }
            s.routing = graph;
            Ok(())
        })
        .map_err(|(c, e)| (if e == GRAPH_STALE { 409 } else { c }, e))?;
    }
    let said = if !apply && raw_xml {
        format!("Found {points} connections in that setup. Nothing changes yet: send it again with apply true to bring it in.")
    } else if !apply {
        format!("Found {points} connections in Matrix's setup. Nothing changes until you press Bring it in.")
    } else if unmapped.is_empty() {
        format!("Brought in {points} crosspoints from Matrix.")
    } else {
        format!("Brought in {points} crosspoints from Matrix. {} has no Etcher device yet, so those points are kept but stay silent.", unmapped.join(", "))
    };
    if apply {
        applog::info("routing", said.clone());
    }
    // The page's dialog reads {graph: {inputs, outputs, crosspoints}, skipped}.
    let g = if apply { app.session().routing } else { im.graph };
    let v = json!({
        "graph": { "inputs": g.inputs, "outputs": g.outputs, "crosspoints": g.crosspoints },
        "skipped": unmapped,
        "warnings": warnings,
        "imported": if apply { json!(points) } else { Value::Null },
        "said": said,
    });
    Ok(v)
}

fn settings_json(app: &App) -> Value {
    let s = lock(&app.settings).clone();
    json!({
        "settings": s,
        "session_unsaved": app.session_unsaved(),
        "exclusive_refused": crate::wasapi::exclusive_refusals().into_iter().map(|(device, reason)| json!({ "device": device, "reason": reason })).collect::<Vec<_>>(),
        "autostart": settings::autostart_enabled(),
        "system_light": settings::system_light(),
        "session_file": session::path().to_string_lossy(),
        "broken_aside": settings::broken_aside().map(|p| p.to_string_lossy().into_owned()),
        "recordings_dir": session::recordings_dir().to_string_lossy(),
        "settings_file": settings::path().to_string_lossy(),
        "version": VERSION,
        "shell": app.shell,
        "effects_file": settings::effects_path().to_string_lossy(),
        // What the next scan will look at, and whether each custom folder is really there.
        "plugin_folders": {
            "vst3_system": crate::vst3::scan::system_roots().iter().filter(|p| p.is_dir()).map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(),
            "vst3": s.vst3_folders(crate::vst3::scan::system_roots()).iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(),
            "vst2": s.vst2_folders(crate::vst2::scan::system_roots()).iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(),
            "vst3_custom_found": !s.vst3_custom_dir.is_empty() && std::path::Path::new(&s.vst3_custom_dir).is_dir(),
            "vst2_custom_found": !s.vst2_custom_dir.is_empty() && std::path::Path::new(&s.vst2_custom_dir).is_dir(),
        },
    })
}

fn save_settings(app: &App, b: Value) -> Out {
    // Lay the post over the settings in memory, so a partial post changes
    // only the fields it carries instead of resetting the rest.
    let old = lock(&app.settings).clone();
    let mut s = merge_settings(&old, b).map_err(bad)?;
    s.window = old.window.clone();
    // Settings first, autostart second: if the file write fails, Windows
    // startup has not changed behind the settings' back.
    let saved = app.save_settings(s).map_err(|e| (409, e))?;
    let mut v = settings_json(app);
    if app.shell && saved.start_with_windows != settings::autostart_enabled() {
        // The settings are saved and live; an autostart failure now is a
        // warning in a successful reply, not a failed save.
        match settings::set_autostart(saved.start_with_windows) {
            Ok(()) => applog::info("app", if saved.start_with_windows { "will start with Windows" } else { "won't start with Windows" }),
            Err(e) => {
                let msg = format!("settings saved, but start with Windows couldn't change: {e}");
                applog::error("app", msg.clone());
                v["warning"] = json!(msg);
            }
        }
    }
    Ok(v)
}

fn open(_app: &App, b: Value) -> Out {
    let what = b["what"].as_str().unwrap_or("");
    let mut cmd = std::process::Command::new("explorer.exe");
    // Open the containing folder rather than "/select,<path>", whose commas
    // explorer splits on paths that contain one.
    let folder = |p: std::path::PathBuf| p.parent().map(|d| d.to_path_buf()).unwrap_or(p);
    match what {
        "session" | "routes" => cmd.arg(folder(session::path())),
        "recordings" => {
            let d = session::recordings_dir();
            let _ = std::fs::create_dir_all(&d);
            cmd.arg(d)
        }
        "settings" => cmd.arg(folder(settings::path())),
        "effects" => cmd.arg(folder(settings::effects_path())),
        "kofi" => cmd.arg(KOFI),
        "source" => cmd.arg(REPO),
        "releases" => cmd.arg(format!("{REPO}/releases")),
        "issues" => cmd.arg(format!("{REPO}/issues/new")),
        "sound" => cmd.arg("ms-settings:sound"),
        _ => return Err(bad("unknown thing to open")),
    };
    cmd.spawn().map_err(|e| (409, e.to_string()))?;
    Ok(json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_queued_control_follows_the_step_into_a_group_or_stops_when_deleted() {
        use crate::fx::{seed, EffectCfg};
        let mut chain = seed().chains.remove(0);
        let mut first = EffectCfg::new("delay", true, "", &[]);
        first.id = "first".into();
        let mut second = first.clone();
        second.id = "second".into();
        let mut rack = EffectCfg::new("group", true, "", &[]);
        rack.effects = vec![first];
        chain.effects = vec![second, rack];
        let edit = serde_json::json!({"step_id": "first", "path": [0]});
        assert_eq!(super::effect_place(&chain, &edit).unwrap(), vec![1, 0]);
        chain.effects.pop();
        assert!(super::effect_place(&chain, &edit).is_err());
        assert_eq!(super::effect_place(&chain, &serde_json::json!({"number": 1})).unwrap(), vec![0]);
    }

    #[test]
    fn play_sig_names_each_playing_slot_and_ignores_position() {
        use crate::session::StripLive;
        let mut a = StripLive { id: "kick".into(), ..Default::default() };
        let b = StripLive { id: "pad".into(), ..Default::default() };
        assert_eq!(super::play_sig(&[a.clone(), b.clone()]), "");
        a.clip = Some(crate::clips::Playing { slot: 2, pos: 0.1, len: 4.0 });
        let one = super::play_sig(&[a.clone(), b.clone()]);
        assert_eq!(one, "kick:2");
        a.clip.as_mut().unwrap().pos = 3.0;
        assert_eq!(super::play_sig(&[a, b]), one);
    }

    use super::{add_midi_track, is_starter_name, looper_press};

    #[test]
    fn macro_knobs_take_numbers_toggles_and_steps() {
        use crate::fx::{EffectCfg, MacroCfg};
        let mut rack = EffectCfg {
            kind: "group".into(),
            macros: vec![MacroCfg { name: "Amount".into(), ..Default::default() }, MacroCfg::default()],
            ..Default::default()
        };
        let mut turn = |b: serde_json::Value| {
            let mut said = Vec::new();
            let r = super::turn_macros(&mut rack, "Rack", b.as_object().unwrap(), &mut said);
            r.map(|_| (rack.macros[0].value, rack.macros[1].value, said))
        };
        let (a, b, said) = turn(serde_json::json!({ "macro1": 0.25 })).unwrap();
        assert_eq!((a, b), (0.25, 0.0));
        assert_eq!(said, ["Rack Amount 0.25"]);
        assert_eq!(turn(serde_json::json!({ "macro1": "+0.5" })).unwrap().0, 0.75);
        assert_eq!(turn(serde_json::json!({ "macro1": "toggle" })).unwrap().0, 0.0);
        assert_eq!(turn(serde_json::json!({ "macro2": 9 })).unwrap().1, 1.0, "kept in range");
        for bad in ["macro0", "macro3", "macro", "mix"] {
            assert!(turn(serde_json::json!({ bad: 0.5 })).is_err(), "{bad}");
        }
        assert!(turn(serde_json::json!({ "macro1": "+NaN" })).is_err());
        assert!(turn(serde_json::json!({ "macro1": true })).is_err());
    }

    #[test]
    fn looper_buttons_follow_ableton() {
        let mut ps = std::collections::BTreeMap::new();
        let now = |ps: &std::collections::BTreeMap<String, f32>| {
            ["capture", "overdub", "play"].map(|k| ps.get(k).copied().unwrap_or(0.0) >= 0.5)
        };
        looper_press(&mut ps, "capture", true);
        assert_eq!(now(&ps), [true, false, true], "Record records");
        looper_press(&mut ps, "overdub", true);
        assert_eq!(now(&ps), [false, true, true], "Overdub while recording closes the take and layers");
        looper_press(&mut ps, "play", true);
        assert_eq!(now(&ps), [false, false, true], "Play plays and ends the layer");
        looper_press(&mut ps, "play", true);
        assert_eq!(now(&ps), [false, false, true], "Play again never pauses");
        looper_press(&mut ps, "overdub", true);
        looper_press(&mut ps, "capture", true);
        assert_eq!(now(&ps), [false, false, true], "Record during an overdub goes back to playing");
        looper_press(&mut ps, "play", false);
        assert_eq!(now(&ps), [false, false, false], "Stop");
        looper_press(&mut ps, "capture", true);
        assert_eq!(now(&ps), [true, false, true], "Record from stopped plays again while it records");
    }
    use crate::session::Session;

    #[test]
    fn scenes_insert_duplicate_and_remove_like_live() {
        use super::{scene_rows_in, SceneOp};
        let clip = |n: &str| Some(crate::clips::Clip { name: n.into(), file: format!("C:\\{n}.wav"), ..Default::default() });
        let mut s = Session::default();
        add_midi_track(&mut s, None, "", 0, "", None);
        s.tracks[0].clips = vec![clip("a"), clip("b"), clip("c")];
        s.scenes = vec![crate::clips::Scene { name: "One".into(), color: String::new() }, crate::clips::Scene { name: "Two".into(), color: String::new() }];
        let names = |s: &Session| s.tracks[0].clips.iter().map(|c| c.as_ref().map(|c| c.name.clone()).unwrap_or_default()).collect::<Vec<_>>();
        scene_rows_in(&mut s, 1, SceneOp::Insert).unwrap();
        assert_eq!(names(&s), ["a", "", "b", "c"], "insert puts an empty row in");
        assert_eq!(s.scenes[2].name, "Two", "scene names move down with their rows");
        scene_rows_in(&mut s, 2, SceneOp::Duplicate).unwrap();
        assert_eq!(names(&s), ["a", "", "b", "b", "c"], "duplicate copies the row under itself");
        assert_eq!(s.scenes[3].name, "Two");
        scene_rows_in(&mut s, 1, SceneOp::Remove).unwrap();
        assert_eq!(names(&s), ["a", "b", "b", "c"], "remove moves the rows under it up");
        scene_rows_in(&mut s, 3, SceneOp::Remove).unwrap();
        assert_eq!(names(&s), ["a", "b", "b"]);
    }

    #[test]
    fn a_new_midi_track_is_named_by_count_and_passes_the_check() {
        let mut s = Session::default();
        let a = add_midi_track(&mut s, None, "", 0, "", None);
        let b = add_midi_track(&mut s, None, "", 0, "", None);
        assert_ne!(a, b);
        assert_eq!(s.tracks[0].name, "1 MIDI");
        assert_eq!(s.tracks[1].name, "2 MIDI");
        s.check().unwrap();
        let t = &s.tracks[0];
        assert!(t.is_midi() && t.from.is_none() && t.input.is_empty());
        assert_eq!((t.to.as_str(), t.midi_from.as_str(), t.midi_channel), ("master", "", 0));
        assert!(is_starter_name(&t.name), "the page treats it as a starter name");
        // Named, with a port and channel and a chain.
        add_midi_track(&mut s, Some("Keys".into()), "Launchkey MIDI", 4, "Piano", Some("none".into()));
        s.check().unwrap();
        let t = &s.tracks[2];
        assert_eq!((t.name.as_str(), t.midi_from.as_str(), t.midi_channel, t.effects.as_str(), t.to.as_str()), ("Keys", "Launchkey MIDI", 4, "Piano", "none"));
    }

    #[test]
    fn midi_track_names_count_up_with_the_strips_already_there() {
        let mut s = Session::default();
        let mut audio = crate::session::Session::default();
        // Two other tracks first: the next name follows the count, as "{n} Audio" does.
        for _ in 0..2 {
            add_midi_track(&mut audio, None, "", 0, "", None);
        }
        s.tracks = audio.tracks;
        add_midi_track(&mut s, None, "", 0, "", None);
        assert_eq!(s.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["1 MIDI", "2 MIDI", "3 MIDI"]);
    }

    use super::{body_limit, check_graph_ends, clip_file_name, graph_sig, has_all_keys, has_any_key, lock, merge_settings, opt_num_bool, opt_str, parse_query, read_line_limited, reserved_clip_stem, saved_param, seq_fresh, Fnv};
    use crate::settings::Settings;
    use serde_json::json;
    use std::hash::Hasher;
    use std::sync::{Arc, Mutex};

    #[test]
    fn whole_object_posts_need_a_marker_key() {
        // Session: {} (an empty body reads as {}) must not pass, and neither
        // may half a session: one key alone would default the other half
        // (a missing master would come back as an empty one).
        assert!(!has_all_keys(&json!({}), &["tracks", "master"]));
        assert!(!has_all_keys(&json!({ "routing": {} }), &["tracks", "master"]));
        assert!(!has_all_keys(&json!({ "tracks": [] }), &["tracks", "master"]));
        assert!(!has_all_keys(&json!({ "master": {} }), &["tracks", "master"]));
        assert!(has_all_keys(&json!({ "tracks": [], "master": {} }), &["tracks", "master"]));
        assert!(!has_all_keys(&json!([]), &["tracks", "master"]));
        // MIDI buttons: the map key, even an empty list, is the intent.
        assert!(!has_any_key(&json!({ "port": "Keys" }), &["map"]));
        assert!(has_any_key(&json!({ "map": [] }), &["map"]));
        // Graph: all three fields, or the missing ones default to empty.
        assert!(!has_all_keys(&json!({ "base": "abc" }), &["inputs", "outputs", "crosspoints"]));
        assert!(!has_all_keys(&json!({ "inputs": [] }), &["inputs", "outputs", "crosspoints"]));
        assert!(has_all_keys(&json!({ "inputs": [], "outputs": [], "crosspoints": [] }), &["inputs", "outputs", "crosspoints"]));
    }

    #[test]
    fn present_but_wrong_typed_fields_are_refused() {
        // Mixer levels: neither field, or a wrong-typed one, is an error
        // instead of a silent no-op success.
        assert!(opt_num_bool(&json!({})).is_err());
        assert!(opt_num_bool(&json!({ "volume": "loud" })).is_err());
        assert!(opt_num_bool(&json!({ "muted": 1 })).is_err());
        assert_eq!(opt_num_bool(&json!({ "volume": 0.5 })).unwrap(), (Some(0.5), None));
        assert_eq!(opt_num_bool(&json!({ "muted": true })).unwrap(), (None, Some(true)));
        // Optional text fields: absent is None, words are Some, junk errs.
        assert_eq!(opt_str(&json!({}), "name").unwrap(), None);
        assert_eq!(opt_str(&json!({ "name": "Keys" }), "name").unwrap(), Some("Keys".into()));
        assert!(opt_str(&json!({ "name": 3 }), "name").is_err());
    }

    #[test]
    fn saved_plugin_knob_values_are_found_by_place() {
        let mut inner = crate::fx::EffectCfg::default();
        inner.uid = "ABC123".into();
        inner.params.insert("Play".into(), 1.0);
        let mut group = crate::fx::EffectCfg::default();
        group.kind = "group".into();
        group.effects = vec![crate::fx::EffectCfg::default(), inner];
        let file = crate::fx::FxFile {
            chains: vec![crate::fx::ChainCfg { name: "Keys".into(), effects: vec![group], ..Default::default() }],
            ..Default::default()
        };
        assert_eq!(saved_param(&file, "keys", &[0, 1], "ABC123", "Play"), Some(1.0));
        assert_eq!(saved_param(&file, "Keys", &[0, 1], "OTHER", "Play"), None, "a different plug-in at that place has no saved value");
        assert_eq!(saved_param(&file, "Keys", &[0, 1], "ABC123", "Stop"), None);
        assert_eq!(saved_param(&file, "Keys", &[9], "ABC123", "Play"), None);
    }

    #[test]
    fn partial_settings_keep_the_rest() {
        let mut old = Settings::default();
        old.mode = "light".into();
        old.latency_ms = 33;
        old.undo_depth = 7;
        let merged = merge_settings(&old, json!({ "latency_ms": 5 })).unwrap();
        assert_eq!(merged.latency_ms, 5);
        assert_eq!(merged.mode, "light", "unset fields keep their current values, not factory ones");
        assert_eq!(merged.undo_depth, 7);
        // The whole object the page sends lays over itself unchanged.
        let whole = serde_json::to_value(&old).unwrap();
        assert_eq!(merge_settings(&old, whole).unwrap(), old);
        assert!(merge_settings(&old, json!({})).is_err());
        assert!(merge_settings(&old, json!({ "nope": 1 })).is_err());
        assert!(merge_settings(&old, json!("x")).is_err());
    }

    #[test]
    fn a_poisoned_lock_recovers_instead_of_panicking() {
        let m = Arc::new(Mutex::new(1));
        let held = Arc::clone(&m);
        let t = std::thread::spawn(move || {
            let _g = held.lock().unwrap();
            panic!("poison on purpose");
        });
        assert!(t.join().is_err());
        *lock(&m) = 2;
        assert_eq!(*lock(&m), 2);
    }

    #[test]
    fn query_strings_decode_once_for_every_handler() {
        let q = parse_query("name=My+Take%201.wav&bare&a=1&a=2&my%20key=v");
        assert_eq!(q["name"], "My Take 1.wav");
        assert_eq!(q["bare"], "", "a key with no = still counts");
        assert_eq!(q["a"], "2", "a repeated key keeps its last value");
        assert_eq!(q["my key"], "v");
        assert!(parse_query("").is_empty());
    }

    #[test]
    fn body_limits_match_the_page() {
        assert_eq!(body_limit("/app/session/set"), 1 << 20);
        assert_eq!(body_limit("/app/clips/add"), 1 << 28);
        assert_eq!(body_limit("/app/editor/save"), 1 << 30);
        assert_eq!(body_limit("/app/fx/chains"), 16 << 20);
        assert_eq!(body_limit("/app/graph"), 16 << 20);
        assert_eq!(body_limit("/app/graph/import-matrix"), 16 << 20);
    }

    #[test]
    fn request_lines_are_capped() {
        use std::io::BufReader;
        let mut r = BufReader::new(std::io::Cursor::new(b"abc\n0123456789\n".to_vec()));
        assert_eq!(read_line_limited(&mut r, 8).unwrap(), "abc\n");
        assert!(read_line_limited(&mut r, 8).is_none(), "the long line is refused");
    }

    #[test]
    fn sequence_numbers_drop_stale_posts() {
        let mut seen: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
        assert!(seq_fresh(&seen, "t1", 1));
        seen.insert("t1".into(), 5);
        assert!(!seq_fresh(&seen, "t1", 5));
        assert!(!seq_fresh(&seen, "t1", 3), "an older post landing late is stale");
        assert!(seq_fresh(&seen, "t1", 6));
        assert!(seq_fresh(&seen, "t2", 1), "other strips keep their own numbers");
    }

    #[test]
    fn windows_device_names_are_not_clip_files() {
        assert!(reserved_clip_stem(&clip_file_name("CON.wav")));
        assert!(reserved_clip_stem("com1.flac"));
        assert!(reserved_clip_stem("LPT9.mp3"));
        assert!(!reserved_clip_stem("console.wav"));
        assert!(!reserved_clip_stem("kick 2.wav"));
    }

    fn test_graph() -> crate::routing_graph::RoutingGraph {
        use crate::routing_graph::{Port, RoutingGraph};
        RoutingGraph {
            inputs: vec![Port { id: "in".into(), name: "In".into(), device: "dev".into(), channels: 2 }],
            outputs: vec![Port { id: "out".into(), name: "Out".into(), device: "dev".into(), channels: 2 }],
            crosspoints: Vec::new(),
        }
    }

    #[test]
    fn graph_signatures_are_stable_and_sensitive() {
        let mut h = Fnv::new();
        assert_eq!(h.finish(), 0xcbf2_9ce4_8422_2325);
        h.write(b"a");
        assert_eq!(h.finish(), 0xaf63_dc4c_8601_ec8c, "FNV-1a of \"a\"");

        let g = test_graph();
        assert_eq!(graph_sig(&g), graph_sig(&g));
        let mut other = g.clone();
        other.crosspoints.push(crate::routing_graph::Crosspoint {
            id: "c1".into(), from: "in".into(), from_channel: 1, to: "out".into(), to_channel: 1, gain: 1.0, muted: false, phase_invert: false,
        });
        assert_ne!(graph_sig(&g), graph_sig(&other));
    }

    #[test]
    fn graph_point_ends_are_checked_against_the_ports() {
        let g = test_graph();
        assert!(check_graph_ends(&g, "in", 2, "out", 1).is_ok());
        assert!(check_graph_ends(&g, "nope", 1, "out", 1).is_err());
        assert!(check_graph_ends(&g, "in", 3, "out", 1).is_err(), "channel past the port");
        assert!(check_graph_ends(&g, "in", 1, "out", 0).is_err(), "channels start at 1");
    }

    #[test]
    fn preview_is_refused_anywhere_but_a_private_cue() {
        use super::{fx, preview_check, MASTER};
        let mut s = Session::default();
        s.master.to = "Speakers".into();
        let fx = |kind: &str| fx::EffectCfg { kind: kind.into(), on: true, ..Default::default() };
        assert!(preview_check(&s, MASTER, &fx("volume"), "Headphones").is_ok());
        assert!(preview_check(&s, MASTER, &fx("volume"), "").unwrap_err().1.contains("cue output"), "no cue output");
        assert!(preview_check(&s, MASTER, &fx("volume"), "Speakers").is_err(), "cue shares the main output");
        assert!(preview_check(&s, "gone", &fx("volume"), "Headphones").is_err());
        assert!(preview_check(&s, MASTER, &fx("group"), "Headphones").is_err());
        assert!(preview_check(&s, MASTER, &fx("no-such-effect"), "Headphones").is_err());
        let synth = fx::EffectCfg { instrument: true, ..fx("plugin") };
        assert!(preview_check(&s, MASTER, &synth, "Headphones").is_err());
    }

    #[test]
    fn starter_names() {
        assert!(is_starter_name("3 Audio"));
        assert!(is_starter_name("12 Audio"));
        assert!(is_starter_name("4 MIDI"));
        assert!(!is_starter_name(" MIDI"));
        assert!(!is_starter_name("Piano MIDI"));
        assert!(!is_starter_name("Mic"));
        assert!(!is_starter_name(" Audio"));
        assert!(!is_starter_name("Game Audio"));
    }
}
