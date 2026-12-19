//! VST2 plugins running inside route chains: the chain step that wraps one,
//! the list of those running now, and opening a plugin's own window. It mirrors
//! `vst3::live`; a missing or broken plugin leaves the sound untouched and
//! shows its reason in the plugin list, the same as a missing VST3.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde_json::{json, Value};

use super::host::{fnv1a, Instance, Runner, MAX_CHUNK_BYTES};
use super::{b64, editor, scan, unb64};
use crate::fx::effects::Effect;
use crate::fx::{effect_at, Bank, EffectCfg};
use crate::miditrack::{Timed, MAX_EVENTS};
use crate::vst3::{on_ui_timeout, post_ui};

/// The sample rate a plugin is loaded at when only its window is wanted.
const EDIT_RATE: f64 = 48_000.0;

/// Identity of a saved-state string. Deterministic (FNV-1a), so the chain
/// sync thread and the editor-close thread agree on equal state, unlike a
/// per-thread `DefaultHasher`. Stored only after a successful apply.
fn state_hash(state: &str) -> u64 {
    fnv1a(state.as_bytes())
}

/// Decode saved settings, refusing oversized blobs before they allocate or
/// reach the plugin. `state_warning` path: callers run the plugin on its
/// defaults instead of failing the load.
fn decode_state(state: &str) -> Result<Option<Vec<u8>>, String> {
    if state.trim().is_empty() {
        return Ok(None);
    }
    let max_chars = MAX_CHUNK_BYTES / 3 * 4 + 1024;
    if state.len() > max_chars {
        return Err(format!("saved plugin settings are too large ({} characters)", state.len()));
    }
    Ok(Some(unb64(state)?))
}

/// Editor-only instances (loaded just to show a window for a step that is
/// not running), keyed by (uid, file, chain, path) so opening the same step
/// twice raises the one window instead of loading a second plugin.
static EDIT_ONLY: Mutex<Vec<(String, String, String, Vec<usize>, Arc<Instance>)>> = Mutex::new(Vec::new());

/// What the audio side, the plugin thread and the API share about one plugin.
pub struct Shared {
    pub uid: String,
    pub file: String,
    pub name: Mutex<String>,
    pub rate: f64,
    pub place: Mutex<(String, Vec<usize>)>,
    pub inst: Mutex<Option<Arc<Instance>>>,
    ready: Mutex<Option<Runner>>,
    pub error: Mutex<String>,
    /// The saved state this instance holds now, so saving it back from its own
    /// window does not load it again.
    applied: AtomicU64,
    /// Settings that arrived while it was still loading.
    pending: Mutex<Option<String>>,
    pub loading: AtomicBool,
}

static LIVE: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());

fn live() -> Vec<Arc<Shared>> {
    let mut g = LIVE.lock().unwrap();
    g.retain(|w| w.strong_count() > 0);
    g.iter().filter_map(Weak::upgrade).collect()
}

/// A VST2 plugin as one step of a chain. Sound passes through untouched until
/// the plugin has finished loading on the plugin thread.
pub struct Vst2Fx {
    shared: Arc<Shared>,
    runner: Option<Runner>,
    ch: usize,
    started: bool,
    /// The notes for the block about to be processed (room made up front).
    notes: Vec<Timed>,
}

impl Vst2Fx {
    pub fn new(chain: &str, path: &[usize], e: &EffectCfg, rate: f32, ch: usize) -> Self {
        let shown = if !e.name.is_empty() {
            e.name.clone()
        } else if !e.uid.is_empty() {
            e.uid.clone()
        } else {
            Path::new(&e.path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
        };
        let shared = Arc::new(Shared {
            uid: e.uid.trim().to_string(),
            file: e.path.trim().to_string(),
            name: Mutex::new(shown),
            rate: rate as f64,
            place: Mutex::new((chain.to_string(), path.to_vec())),
            inst: Mutex::new(None),
            ready: Mutex::new(None),
            error: Mutex::new(String::new()),
            applied: AtomicU64::new(0),
            pending: Mutex::new(None),
            loading: AtomicBool::new(false),
        });
        LIVE.lock().unwrap().push(Arc::downgrade(&shared));
        Self { shared, runner: None, ch: ch.max(1), started: false, notes: Vec::with_capacity(MAX_EVENTS) }
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    fn start(&mut self, state: String) {
        self.started = true;
        let s = Arc::clone(&self.shared);
        let s_err = Arc::clone(&s);
        s.loading.store(true, Ordering::Relaxed);
        // Finding the plugin may mean opening a file in a child process, so do
        // that off the plugin thread.
        let spawned = std::thread::Builder::new()
            .name("etcher-vst2-find".into())
            .spawn(move || {
                let info = match scan::locate(&s.uid, &s.file) {
                    Ok(i) => i,
                    Err(e) => {
                        crate::applog::warn("plugins", format!("{}: {e}", s.name.lock().unwrap()));
                        *s.error.lock().unwrap() = e;
                        s.loading.store(false, Ordering::Relaxed);
                        return;
                    }
                };
                post_ui(move || load_into(&s, &info.path, &state));
            });
        // A failed spawn must not latch "loading" forever: report it and let
        // the next configure() try again.
        if let Err(e) = spawned {
            self.started = false;
            s_err.loading.store(false, Ordering::Relaxed);
            *s_err.error.lock().unwrap() = format!("could not start the plugin finder: {e}");
        }
    }
}

fn load_into(s: &Arc<Shared>, path: &str, state: &str) {
    // Saved settings that are oversized or will not apply never refuse the
    // plugin: it runs on its defaults and the reason is shown instead.
    let mut warn: Vec<String> = Vec::new();
    let bytes = match decode_state(state) {
        Ok(b) => b,
        Err(e) => {
            warn.push(e);
            None
        }
    };
    let r = Instance::load_with_state(Path::new(path), s.rate, bytes.as_deref());
    match r {
        Ok(inst) => {
            if !inst.state_warning.is_empty() {
                warn.push(inst.state_warning.clone());
            }
            let mut applied_state = state.to_string();
            let mut state_ok = warn.is_empty();
            if let Some(st) = s.pending.lock().unwrap().take() {
                applied_state = st.clone();
                match apply(&inst, &st) {
                    Ok(()) => state_ok = true,
                    Err(e) => {
                        warn.push(e);
                        state_ok = false;
                    }
                }
            }
            *s.name.lock().unwrap() = inst.name.clone();
            let inst = Arc::new(inst);
            crate::applog::info("plugins", format!("{} (VST2) is running ({} samples of delay)", inst.name, inst.latency.load(Ordering::Relaxed)));
            *s.ready.lock().unwrap() = Some(Runner::new(Arc::clone(&inst)));
            *s.inst.lock().unwrap() = Some(inst);
            // Only a state that actually landed counts as applied, so a
            // failed apply is retried by the next configure().
            if state_ok {
                s.applied.store(state_hash(&applied_state), Ordering::Relaxed);
            }
            *s.error.lock().unwrap() = warn.join("; ");
        }
        Err(e) => {
            crate::applog::warn("plugins", e.clone());
            *s.error.lock().unwrap() = e;
        }
    }
    // Release: a strip that sees "done loading" also sees the runner above.
    s.loading.store(false, Ordering::Release);
}

fn apply(inst: &Instance, state: &str) -> Result<(), String> {
    match decode_state(state)? {
        Some(bytes) => inst.set_state(&bytes),
        None => Ok(()),
    }
}

impl Effect for Vst2Fx {
    fn set(&mut self, _p: &[f32]) {}

    /// The plug-in's reported latency in samples. Reading the AEffect field
    /// directly is the same call the overview makes while audio runs.
    fn latency_samples(&self) -> u32 {
        self.shared.inst.try_lock().ok().and_then(|g| g.clone()).map(|i| i.refresh_latency()).unwrap_or(0)
    }

    fn process(&mut self, buf: &mut [f32]) {
        if self.runner.is_none() {
            if let Ok(mut g) = self.shared.ready.try_lock() {
                self.runner = g.take();
            }
        }
        if let Some(r) = &mut self.runner {
            r.process_events(buf, self.ch, &self.notes);
        }
        self.notes.clear();
    }

    /// Each block brings its own notes, so a block this step was skipped in
    /// never leaves old ones queued.
    fn midi(&mut self, events: &[Timed]) {
        self.notes.clear();
        self.notes.extend_from_slice(&events[..events.len().min(MAX_EVENTS)]);
    }

    /// Takes the runner first if it just arrived, so the block it lands in is
    /// already processed. A plugin that failed to load stops warming.
    fn warming(&mut self) -> bool {
        if self.runner.is_none() {
            if let Ok(mut g) = self.shared.ready.try_lock() {
                self.runner = g.take();
            }
        }
        self.runner.is_none() && self.shared.loading.load(Ordering::Acquire)
    }

    fn configure(&mut self, e: &EffectCfg, path: &[usize]) {
        {
            let mut p = self.shared.place.lock().unwrap();
            if p.1 != path {
                p.1 = path.to_vec();
            }
        }
        let h = state_hash(&e.state);
        if self.started && self.shared.applied.load(Ordering::Relaxed) == h {
            return;
        }
        // First load, or a retry after a failed one (not loading, no plugin
        // here): (re)start the load with this state. `applied` is stored by
        // the load only once the state has actually landed.
        let loading = self.shared.loading.load(Ordering::Relaxed);
        let has_inst = self.shared.inst.lock().unwrap().is_some();
        if !self.started || (!loading && !has_inst) {
            self.start(e.state.clone());
            return;
        }
        // New saved settings for a plugin that is already here (or still
        // loading, landing in `pending`).
        let s = Arc::clone(&self.shared);
        let st = e.state.clone();
        post_ui(move || {
            let inst = s.inst.lock().unwrap().clone();
            match inst {
                Some(i) => match apply(&i, &st) {
                    Ok(()) => s.applied.store(h, Ordering::Relaxed),
                    Err(e) => crate::applog::warn("plugins", e),
                },
                None => *s.pending.lock().unwrap() = Some(st),
            }
        });
    }
}

impl Drop for Vst2Fx {
    fn drop(&mut self) {
        // A plugin is switched off and released on the thread that made it.
        let r = self.runner.take();
        let s = Arc::clone(&self.shared);
        post_ui(move || {
            // The plugin's window goes with the step, as for VST3.
            let inst = s.inst.lock().unwrap().clone();
            if let Some(i) = inst {
                editor::close_instance(&i);
            }
            drop(r);
            s.ready.lock().unwrap().take();
            s.inst.lock().unwrap().take();
        });
    }
}

// ---------------------------------------------------------------- API helpers

/// The VST2 half of GET /app/plugins: what is installed and what is running.
pub fn overview() -> Value {
    let cache = scan::load_cache();
    let running: Vec<Arc<Shared>> = live();
    let insts: Vec<Option<Arc<Instance>>> = running.iter().map(|s| s.inst.lock().unwrap().clone()).collect();
    // Stored atomic latency (kept fresh by latency_samples while audio
    // runs): polling must never wait on the plugin thread.
    let lat: Vec<u32> = insts.iter().map(|i| i.as_ref().map(|i| i.latency.load(Ordering::Relaxed)).unwrap_or(0)).collect();
    let live: Vec<Value> = running
        .iter()
        .enumerate()
        .map(|(n, s)| {
            let (chain, path) = s.place.lock().unwrap().clone();
            let inst = &insts[n];
            json!({
                "chain": chain,
                "path": path,
                "uid": s.uid,
                "file": s.file,
                "name": *s.name.lock().unwrap(),
                "rate": s.rate,
                "loaded": inst.is_some(),
                "loading": s.loading.load(Ordering::Relaxed),
                "error": *s.error.lock().unwrap(),
                "latency": lat.get(n).copied().unwrap_or(0),
                "params": inst.as_ref().map(|i| i.param_count()).unwrap_or(0),
                "editor": inst.as_ref().map(|i| i.has_editor()).unwrap_or(false),
            })
        })
        .collect();
    json!({
        "scanning": scan::scanning(),
        "scanned": cache.scanned,
        "error": scan::last_error(),
        "plugins": cache.plugins(),
        "failed": cache.failed().into_iter().map(|(p, e)| json!({"path": p, "error": e})).collect::<Vec<_>>(),
        "live": live,
    })
}

/// Look for VST2 plugins again in the background (called with the VST3 rescan).
pub fn rescan(full: bool) {
    if scan::scanning() {
        return;
    }
    let _ = std::thread::Builder::new().name("etcher-vst2-scan".into()).spawn(move || match scan::scan(full, &|_| {}) {
        Ok(c) => crate::applog::info("plugins", format!("found {} VST2 plugin effects", c.plugins().len())),
        Err(e) => crate::applog::warn("plugins", format!("VST2 plugin scan failed: {e}")),
    });
}

fn find_cfg(bank: &Bank, chain: &str, path: &[usize]) -> Result<EffectCfg, String> {
    let mut c = bank.chain(chain).ok_or_else(|| format!("there is no chain called \"{chain}\""))?;
    let e = effect_at(&mut c, path).ok_or_else(|| format!("chain \"{chain}\" has no step at {path:?}"))?;
    Ok(e.clone())
}

/// The running browser preview of this plugin, once it has loaded (waiting up
/// to `max` for that).
fn preview_inst(uid: &str, file: &str, max: std::time::Duration) -> Result<Arc<Instance>, String> {
    let t = std::time::Instant::now();
    loop {
        // The newest one: a replaced preview may still be on its way out.
        let s = live().into_iter().rev().find(|s| s.place.lock().unwrap().0 == crate::fx::PREVIEW && s.uid == uid.trim() && s.file.eq_ignore_ascii_case(file.trim()));
        if let Some(s) = s {
            let inst = s.inst.lock().unwrap().clone();
            if let Some(i) = inst {
                return Ok(i);
            }
            let e = s.error.lock().unwrap().clone();
            if !e.is_empty() && !s.loading.load(Ordering::Acquire) {
                return Err(e);
            }
        }
        if t.elapsed() >= max {
            return Err("The plug-in being previewed has not loaded yet.".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Show the previewed plugin's own window. Closing it saves nothing.
pub fn open_preview(uid: &str, file: &str) -> Result<Value, String> {
    let inst = preview_inst(uid, file, std::time::Duration::from_secs(20))?;
    let name = inst.name.clone();
    let title = format!("{name} - Preview");
    let on_close: editor::OnClose = Box::new(|i: &Arc<Instance>| i.host().io_dirty.store(true, Ordering::Relaxed));
    on_ui_timeout(30, move || editor::open(inst, &title, true, on_close)).ok_or_else(|| format!("{name}'s window did not answer in time (the plugin thread may be busy)"))??;
    Ok(json!({"ok": true, "plugin": name, "running": true}))
}

/// The previewed plugin's settings as they are now, encoded the way a chain
/// step keeps them.
pub fn preview_state(uid: &str, file: &str) -> Result<String, String> {
    let inst = preview_inst(uid, file, std::time::Duration::ZERO)?;
    let st = on_ui_timeout(5, move || inst.state()).ok_or("The plug-in did not answer in time.")??;
    Ok(b64(&st))
}

/// POST /app/plugins/open for a VST2 step: show the plugin's own window. Uses
/// the running copy when a route runs the chain, otherwise loads one just for
/// editing. When the window closes, its settings are saved into the chain.
pub fn open_editor(bank: &Arc<Bank>, chain: &str, path: &[usize]) -> Result<Value, String> {
    let cfg = find_cfg(bank, chain, path)?;
    if !cfg.is_vst2() {
        return Err(format!("step {path:?} in \"{chain}\" is not a VST2 plugin"));
    }
    let (uid, file) = (cfg.uid.trim().to_string(), cfg.path.trim().to_string());
    let running = live().into_iter().find(|s| {
        let p = s.place.lock().unwrap();
        p.0.eq_ignore_ascii_case(chain) && p.1 == path && s.uid == uid && s.file.eq_ignore_ascii_case(&file) && s.inst.lock().unwrap().is_some()
    });
    let (inst, shared) = match &running {
        Some(s) => (s.inst.lock().unwrap().clone().unwrap(), Some(Arc::clone(s))),
        None => {
            // Already editing this step: raise that window instead of
            // loading a second plugin instance.
            let existing = EDIT_ONLY
                .lock()
                .unwrap()
                .iter()
                .find(|e| e.0 == uid && e.1.eq_ignore_ascii_case(&file) && e.2.eq_ignore_ascii_case(chain) && e.3 == path)
                .map(|e| Arc::clone(&e.4));
            if let Some(inst) = existing {
                (inst, None)
            } else {
                let info = scan::locate(&uid, &file)?;
                // The rate a running plugin uses if there is one, else the
                // editor default.
                let rate = live()
                    .first()
                    .map(|s| s.rate)
                    .or_else(|| {
                        let w = crate::asio::wanted_rate();
                        (w > 0).then_some(w as f64)
                    })
                    .unwrap_or(EDIT_RATE);
                let bytes = match decode_state(&cfg.state) {
                    Ok(b) => b,
                    Err(e) => {
                        crate::applog::warn("plugins", e);
                        None
                    }
                };
                let loaded = on_ui_timeout(30, move || Instance::load_with_state(Path::new(&info.path), rate, bytes.as_deref()))
                    .ok_or_else(|| "plugin is still loading after 30 s".to_string())?;
                let inst = loaded?;
                if !inst.state_warning.is_empty() {
                    crate::applog::warn("plugins", inst.state_warning.clone());
                }
                let inst = Arc::new(inst);
                EDIT_ONLY.lock().unwrap().push((uid.clone(), file.clone(), chain.to_string(), path.to_vec(), Arc::clone(&inst)));
                (inst, None)
            }
        }
    };
    let title = format!("{} - {}", inst.name, chain);
    let (bank, chain_s, path_v) = (Arc::clone(bank), chain.to_string(), path.to_vec());
    let on_close: editor::OnClose = Box::new(move |i: &Arc<Instance>| {
        if shared.is_none() {
            EDIT_ONLY.lock().unwrap().retain(|e| !Arc::ptr_eq(&e.4, i));
        }
        // The window session may have changed the plugin's channel counts
        // with or without a word: have the runner re-check before its next
        // call (it rebuilds only if the counts really moved).
        if shared.is_some() {
            i.host().io_dirty.store(true, Ordering::Relaxed);
        }
        match i.state() {
            Ok(bytes) => {
                let st = b64(&bytes);
                let h = state_hash(&st);
                let r = bank.update(|f| {
                    let c = f.chains.iter_mut().find(|c| c.name.eq_ignore_ascii_case(&chain_s)).ok_or("the chain is gone")?;
                    let e = effect_at(c, &path_v).ok_or("the step is gone")?;
                    if !e.is_vst2() || e.uid.trim() != uid || !e.path.trim().eq_ignore_ascii_case(&file) {
                        return Err("the chain changed while the window was open".into());
                    }
                    e.state = st;
                    Ok(())
                });
                match r {
                    Ok(()) => {
                        if let Some(s) = &shared {
                            s.applied.store(h, Ordering::Relaxed);
                        }
                        crate::applog::info("plugins", format!("saved {}'s settings", i.name))
                    }
                    Err(e) => crate::applog::warn("plugins", format!("could not save {}'s settings: {e}", i.name)),
                }
            }
            Err(e) => crate::applog::warn("plugins", e),
        }
    });
    let used_running = running.is_some();
    let name = inst.name.clone();
    let edit_inst = Arc::clone(&inst);
    match on_ui_timeout(10, move || editor::open(inst, &title, true, on_close)) {
        Some(Ok(_)) => {}
        Some(Err(e)) => {
            // No window will ever close for this one: do not leave the
            // editor-only copy registered (a retry loads it afresh).
            if !used_running {
                EDIT_ONLY.lock().unwrap().retain(|x| !Arc::ptr_eq(&x.4, &edit_inst));
            }
            return Err(e);
        }
        None => return Err("plugin window is still opening after 10 s".into()),
    }
    Ok(json!({"ok": true, "plugin": name, "running": used_running}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_identity_is_the_same_on_every_thread() {
        // FNV-1a over the string bytes: no per-thread keys, so equal state
        // compares equal wherever it is hashed.
        assert_eq!(state_hash("abc"), fnv1a(b"abc"));
        assert_eq!(state_hash(""), 0xcbf2_9ce4_8422_2325);
        assert_ne!(state_hash("abc"), state_hash("abd"));
    }

    #[test]
    fn oversized_saved_state_is_refused_before_decoding() {
        let big = "A".repeat(MAX_CHUNK_BYTES / 3 * 4 + 4096);
        assert!(decode_state(&big).unwrap_err().contains("too large"));
        assert_eq!(decode_state("").unwrap(), None);
        assert!(decode_state("not base64 !!").is_err());
        assert_eq!(decode_state(&b64(b"chunk")).unwrap(), Some(b"chunk".to_vec()));
    }
}
