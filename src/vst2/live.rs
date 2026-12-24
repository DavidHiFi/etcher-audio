//! VST2 plugins running inside route chains: the chain step that wraps one,
//! the list of those running now, and opening a plugin's own window. It mirrors
//! `vst3::live`; a missing or broken plugin leaves the sound untouched and
//! shows its reason in the plugin list, the same as a missing VST3.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde_json::{json, Value};

use super::host::{fnv1a, Instance, Runner, MAX_CHUNK_BYTES};
use super::{b64, editor, scan, unb64};
use crate::fx::effects::Effect;
use crate::fx::{Bank, EffectCfg, PluginStep};
use crate::miditrack::{Timed, MAX_EVENTS};
use crate::vst3::{off_thread, on_ui_timeout, post_ui, Fault};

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

/// Editor-only instances follow the step when it moves in its chain.
type EditorKey = (u64, PluginStep);
static EDIT_ONLY: Mutex<Vec<(EditorKey, Weak<Instance>)>> = Mutex::new(Vec::new());

fn standalone_inst(step: &EditorKey) -> Option<Arc<Instance>> {
    EDIT_ONLY.lock().unwrap().iter().find(|(key, _)| key == step).and_then(|(_, inst)| inst.upgrade())
}

fn remember_standalone(step: EditorKey, inst: &Arc<Instance>) {
    let mut editors = EDIT_ONLY.lock().unwrap();
    editors.retain(|(_, i)| i.strong_count() > 0);
    editors.push((step, Arc::downgrade(inst)));
}

pub(crate) fn edited_instances(revision: u64) -> Vec<(PluginStep, Arc<Instance>)> {
    let mut open = Vec::new();
    for s in live() {
        if s.editor_revision.load(Ordering::Acquire) == revision {
            if let (Some(step), Some(inst)) = (&s.step, s.inst.lock().unwrap().clone()) {
                open.push((step.clone(), inst));
            }
        }
    }
    for ((rev, step), inst) in EDIT_ONLY.lock().unwrap().iter() {
        if *rev == revision {
            if let Some(inst) = inst.upgrade() {
                open.push((step.clone(), inst));
            }
        }
    }
    open
}

/// What the audio side, the plugin thread and the API share about one plugin.
pub struct Shared {
    pub uid: String,
    pub file: String,
    step: Option<PluginStep>,
    editor_revision: AtomicU64,
    pub name: Mutex<String>,
    pub rate: f64,
    pub place: Mutex<(String, Vec<usize>)>,
    pub inst: Mutex<Option<Arc<Instance>>>,
    ready: Mutex<Option<Runner>>,
    pub error: Fault,
    /// The saved state this instance holds now, so saving it back from its own
    /// window does not load it again.
    applied: AtomicU64,
    /// Settings that arrived while it was still loading.
    pending: Mutex<Option<String>>,
    pub loading: AtomicBool,
    /// Its usual ms a block (as bits) and whether it sleeps, told by the mix.
    cost: AtomicU32,
    asleep: AtomicBool,
}

static LIVE: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());

/// Put a new plugin on the list the page reads, without waiting for a reader.
fn list(s: &Arc<Shared>) {
    let w = Arc::downgrade(s);
    if let Ok(mut g) = LIVE.try_lock() {
        g.push(w);
        return;
    }
    off_thread("etcher-plugin-list", move || LIVE.lock().unwrap().push(w));
}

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
    /// The last delay read, kept for a block in which the instance is busy, so
    /// delay compensation never flickers to nothing.
    last_lat: AtomicU32,
    /// Where this step sits, and whether the page has been told.
    path: Vec<usize>,
    placed: bool,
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
            step: PluginStep::new(chain, e),
            editor_revision: AtomicU64::new(0),
            name: Mutex::new(shown),
            rate: rate as f64,
            place: Mutex::new((chain.to_string(), path.to_vec())),
            inst: Mutex::new(None),
            ready: Mutex::new(None),
            error: Fault::default(),
            applied: AtomicU64::new(0),
            pending: Mutex::new(None),
            loading: AtomicBool::new(false),
            cost: AtomicU32::new(0),
            asleep: AtomicBool::new(false),
        });
        list(&shared);
        Self { shared, runner: None, ch: ch.max(1), started: false, notes: Vec::with_capacity(MAX_EVENTS), last_lat: AtomicU32::new(0), path: path.to_vec(), placed: true }
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    fn start(&mut self, state: String) {
        self.started = true;
        let s = Arc::clone(&self.shared);
        s.loading.store(true, Ordering::Relaxed);
        // Finding the plugin may mean opening a file in a child process, so do
        // that off the plugin thread.
        off_thread("etcher-vst2-find", move || {
            let info = match scan::locate(&s.uid, &s.file) {
                Ok(i) => i,
                Err(e) => {
                    crate::applog::warn("plugins", format!("{}: {e}", s.name.lock().unwrap()));
                    s.error.set(e);
                    s.loading.store(false, Ordering::Relaxed);
                    return;
                }
            };
            post_ui(move || load_into(&s, &info.path, &state));
        });
    }

    /// The page reads where this step sits. If it is reading right now, the
    /// new place goes in with a later block instead of waiting.
    fn tell_place(&mut self) {
        if self.placed {
            return;
        }
        if let Ok(mut p) = self.shared.place.try_lock() {
            p.1.clone_from(&self.path);
            self.placed = true;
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
            s.error.set(warn.join("; "));
        }
        Err(e) => {
            crate::applog::warn("plugins", e.clone());
            s.error.set(e);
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

impl Vst2Fx {
    /// Someone holding the instance counts as open: look again next block.
    fn window_open(&self) -> bool {
        self.shared.inst.try_lock().map_or(true, |g| g.as_ref().is_some_and(|i| i.window.load(Ordering::Relaxed)))
    }
}

impl Effect for Vst2Fx {
    fn set(&mut self, _p: &[f32]) {}

    /// The plug-in's reported latency in samples. Reading the AEffect field
    /// directly is the same call the overview makes while audio runs.
    fn latency_samples(&self) -> u32 {
        if let Ok(g) = self.shared.inst.try_lock() {
            self.last_lat.store(g.as_ref().map(|i| i.refresh_latency()).unwrap_or(0), Ordering::Relaxed);
        }
        self.last_lat.load(Ordering::Relaxed)
    }

    fn process(&mut self, buf: &mut [f32]) {
        self.tell_place();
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

    fn busy(&mut self) -> bool {
        self.runner.is_none() || self.window_open()
    }

    fn report(&mut self, cost_ms: f32, asleep: bool) {
        self.shared.cost.store(cost_ms.to_bits(), Ordering::Relaxed);
        self.shared.asleep.store(asleep, Ordering::Relaxed);
    }

    /// Closing its window saves what was changed there, so only an open
    /// window holds it.
    fn can_unload(&self) -> bool {
        !self.shared.loading.load(Ordering::Relaxed) && !self.window_open()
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
        if self.path != path {
            self.path.clear();
            self.path.extend_from_slice(path);
            self.placed = false;
            self.tell_place();
        }
        let h = state_hash(&e.state);
        if self.started && self.shared.applied.load(Ordering::Relaxed) == h {
            return;
        }
        // First load, or a retry after a failed one (not loading, no plugin
        // here): (re)start the load with this state. `applied` is stored by
        // the load only once the state has actually landed.
        let loading = self.shared.loading.load(Ordering::Relaxed);
        // Someone holding the instance means there is one.
        let has_inst = self.runner.is_some() || self.shared.inst.try_lock().map(|g| g.is_some()).unwrap_or(true);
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
                "error": s.error.text(),
                "latency": lat.get(n).copied().unwrap_or(0),
                "cost_ms": f32::from_bits(s.cost.load(Ordering::Relaxed)),
                "sleeping": s.asleep.load(Ordering::Relaxed),
                "delay_ms": lat.get(n).copied().unwrap_or(0) as f64 * 1000.0 / s.rate.max(1.0),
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
            let e = s.error.text();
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
pub(crate) fn open_editor(bank: &Arc<Bank>, chain: &str, cfg: &EffectCfg, revision: u64) -> Result<Value, String> {
    let step = PluginStep::new(chain, cfg).ok_or("the plugin step has no saved id")?;
    let key = (revision, step.clone());
    let existing = standalone_inst(&key);
    let running = if existing.is_none() {
        live().into_iter().rev().filter(|s| s.step.as_ref() == Some(&step)).find_map(|s| {
            let previous = s.editor_revision.load(Ordering::Acquire);
            if previous != 0 && previous != revision {
                return None;
            }
            let inst = s.inst.lock().unwrap().clone()?;
            Some((inst, s))
        })
    } else {
        None
    };
    let (inst, shared) = match running {
        Some((inst, s)) => (inst, Some(s)),
        None => {
            if let Some(inst) = existing {
                (inst, None)
            } else {
                let info = scan::locate(cfg.uid.trim(), cfg.path.trim())?;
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
                let load_key = key.clone();
                let inst = on_ui_timeout(30, move || -> Result<Arc<Instance>, String> {
                    if let Some(inst) = standalone_inst(&load_key) {
                        return Ok(inst);
                    }
                    let inst = Arc::new(Instance::load_with_state(Path::new(&info.path), rate, bytes.as_deref())?);
                    remember_standalone(load_key, &inst);
                    Ok(inst)
                })
                .ok_or_else(|| "plugin is still loading after 30 s".to_string())??;
                if !inst.state_warning.is_empty() {
                    crate::applog::warn("plugins", inst.state_warning.clone());
                }
                (inst, None)
            }
        }
    };
    let title = format!("{} - {}", inst.name, chain);
    let used_running = shared.is_some();
    let open_shared = shared.clone();
    let open_bank = Arc::clone(bank);
    let bank = Arc::clone(bank);
    let on_close: editor::OnClose = Box::new(move |i: &Arc<Instance>| {
        if let Some(s) = &shared {
            let _ = s.editor_revision.compare_exchange(revision, 0, Ordering::AcqRel, Ordering::Acquire);
            // The window may have changed the plugin's channel counts.
            i.host().io_dirty.store(true, Ordering::Relaxed);
        } else {
            let closed = Arc::downgrade(i);
            EDIT_ONLY.lock().unwrap().retain(|(_, inst)| !inst.ptr_eq(&closed));
        }
        match i.state() {
            Ok(bytes) => {
                let st = b64(&bytes);
                let h = state_hash(&st);
                let r = bank.update_editor(revision, |f| {
                    step.effect_mut(f)?.state = st;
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
    let name = inst.name.clone();
    match on_ui_timeout(10, move || {
        if open_bank.editor_revision() != revision {
            return Err("the effects changed before the window opened".into());
        }
        let newly_bound = if let Some(s) = &open_shared {
            let previous = s.editor_revision.load(Ordering::Acquire);
            if previous != 0 && previous != revision {
                return Err("the effects changed before the window opened".into());
            }
            s.editor_revision.store(revision, Ordering::Release);
            previous == 0
        } else {
            false
        };
        let inst = if used_running { inst } else { standalone_inst(&key).unwrap_or(inst) };
        let opened = editor::open(inst, &title, true, on_close);
        if let Some(s) = open_shared.filter(|_| newly_bound && opened.is_err()) {
            let _ = s.editor_revision.compare_exchange(revision, 0, Ordering::AcqRel, Ordering::Acquire);
        }
        opened
    }) {
        Some(Ok(_)) => {}
        Some(Err(e)) => return Err(e),
        None => return Err("plugin window is still opening after 10 s".into()),
    }
    Ok(json!({"ok": true, "plugin": name, "running": used_running}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// See the VST3 test of the same name: nothing the page or the plugin
    /// thread can hold may stop the mix thread.
    #[test]
    fn configure_never_waits_for_a_lock() {
        let e = EffectCfg { kind: "vst2".into(), ..Default::default() };
        let mut fx = Vst2Fx::new("t", &[0], &e, 48_000.0, 2);
        let s = Arc::clone(&fx.shared);
        let (tx, rx) = std::sync::mpsc::channel();
        let place = s.place.lock().unwrap();
        let held = (s.error.hold(), s.inst.lock().unwrap());
        std::thread::spawn(move || {
            fx.configure(&e, &[3, 1]);
            let _ = fx.latency_samples();
            let _ = tx.send(fx);
        });
        let got = rx.recv_timeout(std::time::Duration::from_secs(2));
        drop(held);
        drop(place);
        let mut fx = got.expect("configure waited for a lock somebody else held");
        fx.process(&mut [0.0; 8]);
        assert_eq!(s.place.lock().unwrap().1, vec![3, 1], "the page is told the new place once the lock is free");
    }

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
