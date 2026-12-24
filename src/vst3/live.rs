//! Plugins running inside route chains: the chain step that wraps one, the
//! list of every plugin running right now, and the actions the app's API
//! offers (list, rescan, open a plugin's window, switch a step on or off).

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use serde_json::{json, Value};

use super::plugin::{Instance, Runner};
use super::{b64, editor, off_thread, on_ui_timeout, post_ui, scan, unb64, Fault};
use crate::fx::effects::Effect;
use crate::fx::{effect_at, Bank, EffectCfg, PluginStep};
use crate::miditrack::{Timed, MAX_EVENTS};

/// The sample rate a plugin is loaded at when only its window is wanted.
const EDIT_RATE: f64 = 48_000.0;

fn state_hash(state: &str, ctrl: &str) -> u64 {
    let mut h = DefaultHasher::new();
    state.hash(&mut h);
    ctrl.hash(&mut h);
    h.finish()
}

/// What the audio side, the plugin thread and the API share about one plugin.
pub struct Shared {
    pub uid: String,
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
    pending: Mutex<Option<(String, String)>>,
    pub loading: AtomicBool,
    /// Its usual ms a block (as bits) and whether it sleeps, told by the mix.
    cost: AtomicU32,
    asleep: AtomicBool,
    /// The settings (and key-moved values) this instance was asked to load
    /// with, kept so a failed load can be retried after a rescan.
    want: Mutex<Option<(String, String, Vec<(String, f32)>)>>,
    /// Settings harvested from the plugin's own window after knob moves,
    /// waiting for the next session save to write them (see `harvest_all`).
    harvested: Mutex<Option<(String, String)>>,
    /// A debounced harvest is already on its way.
    harvest_posted: AtomicBool,
    /// A restart-flag reconcile is already posted.
    restart_posted: AtomicBool,
}

fn current_inst(s: &Arc<Shared>) -> Option<Arc<Instance>> {
    s.inst.try_lock().ok().and_then(|g| g.clone())
}

// ------------------------------------------------------------ loading marker
//
// Before a live load starts, a marker naming the plugin is written; a
// successful load clears it. A marker still there when the next load of the
// same plugin is attempted means the last attempt died (panic here, or the
// whole app went down), so that attempt is skipped with a clear error
// instead of crash-looping on every start. Toggling the step tries again.

fn marker_path() -> PathBuf {
    crate::settings::dir().join("plugin-loading.json")
}

fn marker_text(path: &str, uid: &str, at: u64) -> String {
    json!({"path": path, "uid": uid, "at": at}).to_string()
}

fn marker_matches(text: &str, path: &str, uid: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return false };
    v["path"].as_str().is_some_and(|p| p.eq_ignore_ascii_case(path)) && v["uid"].as_str().is_some_and(|u| u.eq_ignore_ascii_case(uid))
}

fn write_marker(path: &str, uid: &str) {
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let p = marker_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(&p, marker_text(path, uid, at));
}

fn clear_marker(path: &str, uid: &str) {
    let p = marker_path();
    if std::fs::read_to_string(&p).is_ok_and(|t| marker_matches(&t, path, uid)) {
        let _ = std::fs::remove_file(&p);
    }
}

/// True (once) if the marker says this plugin died loading last time. The
/// marker is consumed either way, so a manual retry gets its chance.
fn marker_blocks(path: &str, uid: &str) -> bool {
    let p = marker_path();
    let hit = std::fs::read_to_string(&p).is_ok_and(|t| marker_matches(&t, path, uid));
    if hit {
        let _ = std::fs::remove_file(&p);
    }
    hit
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

/// Standalone editor instances follow the step when it moves in its chain.
type EditorKey = (u64, PluginStep);
static STANDALONE: OnceLock<Mutex<HashMap<EditorKey, Weak<Instance>>>> = OnceLock::new();

fn standalone_map() -> &'static Mutex<HashMap<EditorKey, Weak<Instance>>> {
    STANDALONE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn standalone_inst(step: &EditorKey) -> Option<Arc<Instance>> {
    standalone_map().lock().unwrap().get(step).and_then(Weak::upgrade)
}

fn remember_standalone(step: EditorKey, inst: Arc<Instance>) -> Arc<Instance> {
    let mut editors = standalone_map().lock().unwrap();
    editors.retain(|_, i| i.strong_count() > 0);
    let slot = editors.entry(step).or_default();
    if let Some(existing) = slot.upgrade() {
        return existing;
    }
    *slot = Arc::downgrade(&inst);
    inst
}

fn forget_standalone(step: &EditorKey, inst: &Arc<Instance>) {
    let mut editors = standalone_map().lock().unwrap();
    if editors.get(step).is_some_and(|i| i.ptr_eq(&Arc::downgrade(inst))) {
        editors.remove(step);
    }
}

/// The rate a standalone editor load should use: a running plugin's rate
/// (the session rate every chain shares), else the ASIO rate the settings
/// ask for, else the old 48 kHz default (F16).
fn edit_rate() -> f64 {
    if let Some(s) = live().into_iter().next() {
        if s.rate > 0.0 {
            return s.rate;
        }
    }
    let r = crate::settings::load().asio_sample_rate;
    if r > 0 { r as f64 } else { EDIT_RATE }
}

/// A plugin as one step of a chain. Sound passes through untouched until the
/// plugin has finished loading on the plugin thread.
pub struct PluginFx {
    shared: Arc<Shared>,
    runner: Option<Runner>,
    ch: usize,
    started: bool,
    /// The notes for the block about to be processed (room made up front).
    notes: Vec<Timed>,
    /// The last latency read, handed back when the shared instance cannot
    /// be borrowed this block, so lock contention cannot flicker the
    /// mixer's delay compensation to zero.
    last_lat: AtomicU32,
    /// One latency refresh is posted to the plugin thread (shared so the
    /// posted job can clear it).
    refresh_posted: Arc<AtomicBool>,
    /// Processing was switched off while bypassed; switch it back on the
    /// next block this step runs in.
    suspended: bool,
    /// The sidechain tap is feeding this step right now (edge-tracked so
    /// the plugin-thread activation job is posted once per change).
    sc_active: bool,
    /// The runner's failure has been written into the shared error.
    reported_fail: bool,
    /// Where this step sits, and whether the page has been told.
    path: Vec<usize>,
    placed: bool,
    /// Where the note-offs of a switched-off instrument sound.
    sink: Vec<f32>,
}

impl PluginFx {
    pub fn new(chain: &str, path: &[usize], e: &EffectCfg, rate: f32, ch: usize) -> Self {
        let shared = Arc::new(Shared {
            uid: e.uid.to_ascii_uppercase(),
            step: PluginStep::new(chain, e),
            editor_revision: AtomicU64::new(0),
            name: Mutex::new(if e.name.is_empty() { e.uid.clone() } else { e.name.clone() }),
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
            want: Mutex::new(None),
            harvested: Mutex::new(None),
            harvest_posted: AtomicBool::new(false),
            restart_posted: AtomicBool::new(false),
        });
        list(&shared);
        Self { shared, runner: None, ch: ch.max(1), started: false, notes: Vec::with_capacity(MAX_EVENTS), last_lat: AtomicU32::new(0), refresh_posted: Arc::new(AtomicBool::new(false)), suspended: false, sc_active: false, reported_fail: false, path: path.to_vec(), placed: true, sink: Vec::with_capacity(512 * ch.max(1)) }
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    fn start(&mut self, state: String, ctrl: String, moved: Vec<(String, f32)>) {
        self.started = true;
        let s = Arc::clone(&self.shared);
        s.loading.store(true, Ordering::Relaxed);
        // Finding the plugin may mean a scan, so do that off the plugin
        // thread. The caller may be the mix thread: it takes no lock here.
        off_thread("etcher-plugin-find", move || {
            *s.want.lock().unwrap() = Some((state.clone(), ctrl.clone(), moved.clone()));
            *s.harvested.lock().unwrap() = None;
            let info = match scan::locate(&s.uid) {
                Ok(i) => i,
                Err(e) => {
                    crate::applog::warn("plugins", format!("{}: {e}", s.name.lock().unwrap()));
                    s.error.set(e);
                    s.loading.store(false, Ordering::Relaxed);
                    return;
                }
            };
            post_ui(move || load_into(&s, &info.path, &state, &ctrl, &moved));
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

    /// Take a freshly published runner, replacing the current one: after a
    /// restart reconcile the bus layout may have changed under the old one.
    fn adopt_runner(&mut self) {
        if let Ok(mut g) = self.shared.ready.try_lock() {
            if g.is_some() {
                let old = std::mem::replace(&mut self.runner, g.take());
                if let Some(old) = old {
                    // Its buffers are freed where plugins are let go.
                    post_ui(move || drop(old));
                }
                self.reported_fail = false;
                // A fresh runner is a fresh chance: its own failure flag
                // starts clear, so the instance flag it may have tripped
                // on a previous runner clears with it (a runner that
                // fails again re-trips both within a few blocks).
                if let Some(r) = &self.runner {
                    r.inst.failed.store(false, Ordering::Relaxed);
                }
                self.shared.error.clear();
                // A sidechain tap picked while this plugin was still
                // loading spent its on/off edge before anyone could switch
                // the bus: switch it now that a runner (and instance) exist.
                if let Some(r) = &self.runner {
                    let i = Arc::clone(&r.inst);
                    if i.sidechain_active() != self.sc_active {
                        let on = self.sc_active;
                        post_ui(move || i.set_sidechain_active(on));
                    }
                }
            }
        }
    }
}

fn load_into(s: &Arc<Shared>, path: &str, state: &str, ctrl: &str, moved: &[(String, f32)]) {
    // A marker left by a load that died last time: skip this attempt once,
    // with the reason where the owner will see it, instead of dying again.
    if marker_blocks(path, &s.uid) {
        let e = format!("{} crashed while loading last time, so it was not started (toggle its step off and on to try again)", s.name.lock().unwrap());
        crate::applog::warn("plugins", &e);
        s.error.set(e);
        s.loading.store(false, Ordering::Release);
        return;
    }
    write_marker(path, &s.uid);
    // The first saved settings land while the processor is still off;
    // processing starts only after they are in.
    let r = catch_unwind(AssertUnwindSafe(|| -> Result<Instance, String> {
        let inst = Instance::load(Path::new(path), &s.uid, s.rate)?;
        apply(&inst, state, ctrl)?;
        inst.start_processing()?;
        Ok(inst)
    }))
    .map_err(|_| format!("{} panicked while loading; its step was left off (toggle it to try again)", s.name.lock().unwrap()));
    match r {
        Ok(Ok(inst)) => {
            if let Some((st, ct)) = s.pending.lock().unwrap().take() {
                let _ = apply(&inst, &st, &ct);
            }
            reapply(&inst, moved);
            // Saved settings may have changed the true delay (oversampling)
            // without the plugin raising its changed flag.
            inst.force_latency();
            *s.name.lock().unwrap() = inst.name.clone();
            if !inst.warning().is_empty() {
                crate::applog::warn("plugins", inst.warning());
            }
            let inst = Arc::new(inst);
            crate::applog::info("plugins", format!("{} is running ({} samples of delay)", inst.name, inst.latency.load(Ordering::Relaxed)));
            *s.ready.lock().unwrap() = Some(Runner::new(Arc::clone(&inst)));
            *s.inst.lock().unwrap() = Some(inst);
            s.error.clear();
            // The instance now holds these settings (a later harvest may
            // supersede them; the harvest keeps its own copy).
            s.applied.store(state_hash(state, ctrl), Ordering::Relaxed);
            let _ = s.harvested.lock().unwrap().take();
            clear_marker(path, &s.uid);
        }
        Ok(Err(e)) => {
            crate::applog::warn("plugins", &e);
            s.error.set(e);
            // The plugin answered and refused; a retry is allowed.
            clear_marker(path, &s.uid);
        }
        Err(e) => {
            // A panic while loading: the marker stays, so the next attempt
            // is skipped once instead of panicking in a loop.
            crate::applog::warn("plugins", &e);
            s.error.set(e);
        }
    }
    // Release: a strip that sees "done loading" also sees the runner above.
    s.loading.store(false, Ordering::Release);
}

/// Post (once) a plugin-thread job that folds the plugin's restart flags
/// into the running instance and publishes a fresh runner if the bus
/// layout changed.
fn schedule_reconcile(s: &Arc<Shared>, inst: &Arc<Instance>) {
    if inst.edits.restart_flags() == 0 || s.restart_posted.swap(true, Ordering::Relaxed) {
        return;
    }
    let (s2, i2) = (Arc::clone(s), Arc::clone(inst));
    post_ui(move || {
        s2.restart_posted.store(false, Ordering::Relaxed);
        let flags = i2.edits.take_restart();
        if flags == 0 {
            return;
        }
        match i2.reconcile(flags) {
            Ok(true) => *s2.ready.lock().unwrap() = Some(Runner::new(Arc::clone(&i2))),
            Ok(false) => {}
            Err(e) => {
                crate::applog::warn("plugins", &e);
                s2.error.set(e);
            }
        }
    });
}

/// Ask (once, debounced) for the plugin's current settings to be harvested
/// on the plugin thread into `Shared::harvested`, so knob moves made in the
/// plugin's own window survive a session save even while the window is
/// still open. The save itself writes them via `harvest_all`.
fn schedule_harvest(s: &Arc<Shared>, inst: &Arc<Instance>) {
    let revision = s.editor_revision.load(Ordering::Acquire);
    if revision == 0 || s.harvest_posted.swap(true, Ordering::Relaxed) {
        return;
    }
    let (s2, i2) = (Arc::clone(s), Arc::clone(inst));
    off_thread("etcher-plugin-harvest", move || {
        // Trailing debounce: wait until the knob moves settle.
        loop {
            let t = i2.edits.touched.load(Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(800));
            if i2.edits.touched.load(Ordering::Relaxed) == t {
                break;
            }
        }
        post_ui(move || {
            s2.harvest_posted.store(false, Ordering::Relaxed);
            if s2.editor_revision.load(Ordering::Acquire) != revision || !i2.edits.dirty.load(Ordering::Relaxed) {
                return;
            }
            let t = i2.edits.touched.load(Ordering::Relaxed);
            match i2.state() {
                Ok((st, ct)) => {
                    let (st, ct) = (b64(&st), if ct.is_empty() { String::new() } else { b64(&ct) });
                    *s2.harvested.lock().unwrap() = Some((st, ct));
                    if i2.edits.touched.load(Ordering::Relaxed) == t {
                        i2.edits.dirty.store(false, Ordering::Relaxed);
                    }
                }
                Err(e) => crate::applog::warn("plugins", e),
            }
        });
    });
}

/// An explicit set save also includes unclosed windows on bypassed and
/// unrouted steps. Read native state on the plug-in thread without holding
/// any bank or editor locks. A timeout must never write to a later set.
pub(crate) fn capture_open_editors(bank: &Bank) -> Result<(), String> {
    let revision = bank.editor_revision();
    let v2 = crate::vst2::live::edited_instances(revision);
    let mut v3 = Vec::new();
    for s in live() {
        if s.editor_revision.load(Ordering::Acquire) == revision {
            if let (Some(step), Some(inst)) = (&s.step, s.inst.lock().unwrap().clone()) {
                v3.push((step.clone(), inst));
            }
        }
    }
    for ((rev, step), inst) in standalone_map().lock().unwrap().iter() {
        if *rev == revision {
            if let Some(inst) = inst.upgrade() {
                v3.push((step.clone(), inst));
            }
        }
    }
    if v2.is_empty() && v3.is_empty() {
        return Ok(());
    }
    let states = on_ui_timeout(8, move || {
        let mut states = Vec::new();
        for (step, inst) in v2 {
            let bytes = inst.state().map_err(|e| format!("Couldn't read {}: {e}", inst.name))?;
            states.push((step, b64(&bytes), None));
        }
        for (step, inst) in v3 {
            let (st, ct) = inst.state().map_err(|e| format!("Couldn't read {}: {e}", inst.name))?;
            states.push((step, b64(&st), Some(b64(&ct))));
        }
        Ok::<_, String>(states)
    }).ok_or("A plug-in didn't respond. Close its window and try saving again.")??;
    bank.update_editor(revision, |f| {
        for (step, state, ctrl) in states {
            // A deleted step has no settings to save.
            if let Ok(effect) = step.effect_mut(f) {
                effect.state = state;
                if let Some(ctrl) = ctrl {
                    effect.ctrl = ctrl;
                }
            }
        }
        Ok(())
    })
}

/// Harvest every running plugin's current settings into the bank, the way
/// Live reads plug-in state when a set is saved. Call this from the session
/// save/quit paths (in `serve.rs`/`session.rs`, outside this module's files)
/// so window knob moves are not lost while a window is still open.
pub fn harvest_all(bank: &Arc<Bank>) -> usize {
    let revision = bank.editor_revision();
    let mut saved = 0;
    for s in live() {
        let Some(step) = &s.step else { continue };
        if s.editor_revision.load(Ordering::Acquire) != revision {
            continue;
        }
        let Some(inst) = s.inst.lock().unwrap().clone() else { continue };
        let got = s.harvested.lock().unwrap().take().or_else(|| {
            if inst.edits.dirty.load(Ordering::Relaxed) {
                inst.state().ok().map(|(st, ct)| (b64(&st), if ct.is_empty() { String::new() } else { b64(&ct) }))
            } else {
                None
            }
        });
        let Some((st, ct)) = got else { continue };
        let r = bank.update_editor(revision, |f| {
            if s.editor_revision.load(Ordering::Acquire) != revision {
                return Err("the plugin window closed while saving".into());
            }
            let e = step.effect_mut(f)?;
            e.state = st;
            e.ctrl = ct;
            Ok(())
        });
        match r {
            Ok(()) => {
                saved += 1;
                inst.edits.dirty.store(false, Ordering::Relaxed);
            }
            Err(e) => crate::applog::warn("plugins", format!("could not save {}'s settings: {e}", inst.name)),
        }
    }
    saved
}

/// Retry one failed load now that a rescan may have found the plugin (or a
/// licence may have been fixed since). Finder-thread first, like `start`.
fn retry_shared(s: &Arc<Shared>) {
    if s.loading.load(Ordering::Relaxed) || s.inst.lock().unwrap().is_some() || !s.error.is_set() {
        return;
    }
    let Some((state, ctrl, moved)) = s.want.lock().unwrap().clone() else { return };
    s.loading.store(true, Ordering::Relaxed);
    let sf = Arc::clone(s);
    let spawned = std::thread::Builder::new().name("etcher-plugin-find".into()).spawn(move || {
        let info = match scan::locate(&sf.uid) {
            Ok(i) => i,
            Err(e) => {
                sf.error.set(e);
                sf.loading.store(false, Ordering::Relaxed);
                return;
            }
        };
        post_ui(move || load_into(&sf, &info.path, &state, &ctrl, &moved));
    });
    if spawned.is_err() {
        s.loading.store(false, Ordering::Relaxed);
    }
}

fn apply(inst: &Instance, state: &str, ctrl: &str) -> Result<(), String> {
    let st = if state.is_empty() { Vec::new() } else { unb64(state)? };
    let ct = if ctrl.is_empty() { Vec::new() } else { unb64(ctrl)? };
    if st.is_empty() && ct.is_empty() {
        return Ok(());
    }
    inst.set_state(&st, &ct)
}

impl Effect for PluginFx {
    fn set(&mut self, _p: &[f32]) {}

    /// The plug-in's reported latency in samples, from atomics only (this
    /// runs on the mix thread at a stage boundary): a changed flag posts one
    /// refresh to the plug-in thread, which alone calls the processor.
    fn latency_samples(&self) -> u32 {
        let inst = current_inst(&self.shared);
        let Some(inst) = inst else { return self.last_lat.load(Ordering::Relaxed) };
        // A processor that keeps failing passes dry and reports no delay.
        if inst.failed.load(Ordering::Relaxed) {
            self.last_lat.store(0, Ordering::Relaxed);
            return 0;
        }
        // Restart flags (IO, routing, controller remaps, latency) are folded
        // in on the plugin thread, once, however often they are raised.
        schedule_reconcile(&self.shared, &inst);
        if inst.edits.latency_changed.load(Ordering::Relaxed) && !self.refresh_posted.swap(true, Ordering::Relaxed) {
            let flag = Arc::clone(&self.refresh_posted);
            let inst2 = Arc::clone(&inst);
            post_ui(move || {
                inst2.refresh_latency();
                flag.store(false, Ordering::Relaxed);
            });
        }
        let l = inst.latency.load(Ordering::Relaxed);
        self.last_lat.store(l, Ordering::Relaxed);
        l
    }

    fn process(&mut self, buf: &mut [f32]) {
        self.tell_place();
        self.adopt_runner();
        if self.suspended {
            // Back on after a bypass: restart processing on the plugin
            // thread (queued behind the suspend that turned it off).
            self.suspended = false;
            if let Some(i) = current_inst(&self.shared) {
                post_ui(move || {
                    let _ = i.set_processing(true);
                });
            }
        }
        if let Some(r) = &mut self.runner {
            r.process_events(buf, self.ch, &self.notes);
            self.notes.clear();
            if r.failed && !self.reported_fail {
                self.reported_fail = true;
                let (s, i) = (Arc::clone(&self.shared), Arc::clone(&r.inst));
                post_ui(move || s.error.set(format!("{} keeps failing; its sound passes dry (toggle the step off and on to try it again)", i.name)));
            }
            if r.inst.edits.dirty.load(Ordering::Relaxed) {
                schedule_harvest(&self.shared, &r.inst);
            }
        }
        // No runner yet: the notes stay queued for the block the plugin
        // lands in, instead of being thrown away while it loads.
    }

    /// Each block brings its own notes, so a block this step was skipped in
    /// never leaves old ones queued. While the plugin is still loading they
    /// queue up instead, capped, for its first block.
    fn midi(&mut self, events: &[Timed]) {
        if self.runner.is_none() {
            for t in events {
                if self.notes.len() < MAX_EVENTS {
                    self.notes.push(*t);
                }
            }
            return;
        }
        self.notes.clear();
        self.notes.extend_from_slice(&events[..events.len().min(MAX_EVENTS)]);
    }

    /// Feed the sidechain tap into the runner, and switch the plugin's
    /// sidechain bus on (once per change, on the plugin thread).
    fn set_sidechain(&mut self, buf: &[f32]) {
        if let Some(r) = &mut self.runner {
            r.set_sidechain(buf);
        }
        let on = !buf.is_empty();
        if on != self.sc_active {
            // Only spend the edge once it can actually be posted: with no
            // instance yet the edge is kept, and `adopt_runner` switches
            // the bus when the plugin lands.
            let inst = self.runner.as_ref().map(|r| Arc::clone(&r.inst)).or_else(|| current_inst(&self.shared));
            if let Some(i) = inst {
                self.sc_active = on;
                post_ui(move || i.set_sidechain_active(on));
            }
        }
    }

    /// While switched off: flood any notes still sounding inside the plugin
    /// with their note-offs (once — the flood clears the held list), then
    /// suspend its processing on the plugin thread, the way Live suspends a
    /// bypassed device. Called every off block; both steps are one-shots.
    fn listen(&mut self, buf: &[f32]) {
        if let Some(r) = &mut self.runner {
            if r.has_held_notes() {
                self.notes.clear();
                r.held_offs(&mut self.notes);
                self.sink.clear();
                self.sink.resize(buf.len(), 0.0);
                r.process_events(&mut self.sink, self.ch, &self.notes);
            }
            if r.inst.edits.dirty.load(Ordering::Relaxed) {
                schedule_harvest(&self.shared, &r.inst);
            }
        }
        self.notes.clear();
        if !self.suspended {
            self.suspended = true;
            if let Some(i) = current_inst(&self.shared) {
                post_ui(move || {
                    let _ = i.set_processing(false);
                });
            }
        }
    }

    fn busy(&mut self) -> bool {
        let Some(r) = &self.runner else { return true };
        let e = &r.inst.edits;
        if e.dirty.load(Ordering::Relaxed) {
            schedule_harvest(&self.shared, &r.inst);
        }
        r.inst.window.load(Ordering::Relaxed) || e.queue.try_lock().map_or(true, |q| !q.is_empty())
    }

    fn tail(&self) -> u32 {
        self.runner.as_ref().map_or(0, |r| r.inst.tail.load(Ordering::Relaxed))
    }

    fn report(&mut self, cost_ms: f32, asleep: bool) {
        self.shared.cost.store(cost_ms.to_bits(), Ordering::Relaxed);
        self.shared.asleep.store(asleep, Ordering::Relaxed);
    }

    /// A knob moved in its window stays here until the set is saved.
    fn can_unload(&self) -> bool {
        let Some(r) = &self.runner else { return !self.shared.loading.load(Ordering::Relaxed) };
        let edited = self.shared.editor_revision.load(Ordering::Relaxed) != 0 && r.inst.edits.dirty.load(Ordering::Relaxed);
        !edited && !r.inst.window.load(Ordering::Relaxed) && self.shared.harvested.try_lock().is_ok_and(|h| h.is_none())
    }

    /// Takes the runner first if it just arrived, so the block it lands in is
    /// already processed. A plugin that failed to load stops warming.
    fn warming(&mut self) -> bool {
        self.adopt_runner();
        self.runner.is_none() && self.shared.loading.load(Ordering::Acquire)
    }

    fn configure(&mut self, e: &EffectCfg, path: &[usize]) {
        if self.path != path {
            self.path.clear();
            self.path.extend_from_slice(path);
            self.placed = false;
            self.tell_place();
        }
        let h = state_hash(&e.state, &e.ctrl);
        let s = &self.shared;
        let failed = s.error.is_set();
        let no_inst = s.inst.try_lock().map(|g| g.is_none()).unwrap_or(false);
        let loading = s.loading.load(Ordering::Relaxed);
        if self.started && s.applied.load(Ordering::Relaxed) == h && !failed {
            return;
        }
        if self.started && loading && s.applied.load(Ordering::Relaxed) == h {
            return;
        }
        s.applied.store(h, Ordering::Relaxed);
        if !self.started {
            self.start(e.state.clone(), e.ctrl.clone(), e.params.iter().map(|(k, v)| (k.clone(), *v)).collect());
            return;
        }
        // A load that failed is not terminal: with the same settings, try
        // the load again (the plugin may have been installed, licensed or
        // rescanned since). A failed apply on a running plugin instead
        // falls through to the apply job below, which is its own retry.
        if failed && no_inst && !loading {
            self.start(e.state.clone(), e.ctrl.clone(), e.params.iter().map(|(k, v)| (k.clone(), *v)).collect());
            return;
        }
        // New saved settings for a plugin that is already here. The applied
        // hash is only kept on success (stamped in the job), so a failed
        // apply is retried by the next configure instead of being forgotten.
        let s = Arc::clone(&self.shared);
        let (st, ct) = (e.state.clone(), e.ctrl.clone());
        post_ui(move || {
            let inst = s.inst.lock().unwrap().clone();
            match inst {
                Some(i) => match apply(&i, &st, &ct) {
                    Ok(()) => {
                        s.applied.store(h, Ordering::Relaxed);
                        s.error.clear();
                        // The new settings may have changed the true delay
                        // (oversampling) without the plugin raising its flag.
                        i.force_latency();
                    }
                    Err(e) => {
                        crate::applog::warn("plugins", &e);
                        s.error.set(e);
                        s.applied.store(0, Ordering::Relaxed);
                    }
                },
                None => *s.pending.lock().unwrap() = Some((st, ct)),
            }
        });
    }
}

impl Drop for PluginFx {
    fn drop(&mut self) {
        // A plugin is switched off and released on the thread that made it.
        let r = self.runner.take();
        let s = Arc::clone(&self.shared);
        post_ui(move || {
            // The plugin's window goes with the step: close it (its
            // close-save will find the step gone and say so) before the
            // instance it draws through is released.
            if let Some(i) = s.inst.lock().unwrap().clone() {
                editor::close_instance(&i);
            }
            drop(r);
            s.ready.lock().unwrap().take();
            s.inst.lock().unwrap().take();
        });
    }
}

// ---------------------------------------------------------------- API helpers

/// The health panel only needs the names of failed instances. Avoid
/// reloading the scan cache or querying any controller during a poll.
pub fn failed_names() -> Vec<String> {
    let mut names = Vec::new();
    for slot in live() {
        if slot.loading.load(Ordering::Acquire) {
            continue;
        }
        let failed = current_inst(&slot).is_some_and(|i| i.failed.load(Ordering::Relaxed));
        if failed || slot.error.is_set() {
            names.push(slot.name.lock().unwrap().clone());
        }
    }
    names.sort_unstable();
    names.dedup();
    names
}

/// GET /app/plugins: what is installed and what is running.
pub fn overview() -> Value {
    let cache = scan::load_cache();
    let running: Vec<Arc<Shared>> = live();
    let insts: Vec<Option<Arc<Instance>>> = running.iter().map(|s| s.inst.lock().unwrap().clone()).collect();
    // Atomics only: this runs on the API thread every poll, so it must
    // never call into a plugin or post work to the plugin thread. Latency,
    // parameter count, editor presence and failure are all cached on the
    // instance by the plugin thread.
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
                "name": *s.name.lock().unwrap(),
                "rate": s.rate,
                "loaded": inst.is_some(),
                "loading": s.loading.load(Ordering::Relaxed),
                "error": s.error.text(),
                "latency": inst.as_ref().map(|i| if i.failed.load(Ordering::Relaxed) { 0 } else { i.latency.load(Ordering::Relaxed) }).unwrap_or(0),
                "cost_ms": f32::from_bits(s.cost.load(Ordering::Relaxed)),
                "sleeping": s.asleep.load(Ordering::Relaxed),
                "delay_ms": inst.as_ref().map(|i| if i.failed.load(Ordering::Relaxed) { 0 } else { i.latency.load(Ordering::Relaxed) }).unwrap_or(0) as f64 * 1000.0 / s.rate.max(1.0),
                "failed": inst.as_ref().is_some_and(|i| i.failed.load(Ordering::Relaxed)),
                "warning": inst.as_ref().map(|i| i.warning()).unwrap_or_default(),
                "params": inst.as_ref().map(|i| i.param_count()).unwrap_or(0),
                "editor": inst.as_ref().map(|i| i.has_editor()).unwrap_or(false),
                "midi_out_events": inst.as_ref().map(|i| i.out_events_seen.load(Ordering::Relaxed)).unwrap_or(0),
                "param_changes_out": inst.as_ref().map(|i| i.out_params_seen.load(Ordering::Relaxed)).unwrap_or(0),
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
        "vst2": crate::vst2::live::overview(),
    })
}

/// POST /app/plugins/rescan: look for plugins again in the background.
pub fn rescan(full: bool) -> Result<Value, String> {
    if scan::scanning() {
        return Err("a plugin scan is already running".into());
    }
    crate::vst2::live::rescan(full);
    std::thread::Builder::new()
        .name("etcher-plugin-scan".into())
        .spawn(move || match scan::scan(full, &|_| {}) {
            Ok(c) => {
                crate::applog::info("plugins", format!("found {} plugin effects", c.plugins().len()));
                // A rescan may have found (or fixed) a plugin whose load
                // failed earlier: retry those steps now.
                for s in live() {
                    retry_shared(&s);
                }
            }
            Err(e) => crate::applog::warn("plugins", format!("plugin scan failed: {e}")),
        })
        .map_err(|e| e.to_string())?;
    Ok(json!({"ok": true, "scanning": true}))
}

fn find_cfg(bank: &Bank, chain: &str, path: &[usize], id: Option<&str>) -> Result<(EffectCfg, u64), String> {
    let (mut c, revision) = bank.editor_chain(chain).ok_or_else(|| format!("there is no chain called \"{chain}\""))?;
    let e = if let Some(id) = id {
        crate::fx::step_by_id(&c.effects, id).ok_or("This plug-in is no longer in the chain.")?
    } else {
        effect_at(&mut c, path).ok_or_else(|| format!("chain \"{chain}\" has no step at {path:?}"))?
    };
    Ok((e.clone(), revision))
}

/// POST /app/plugins/open: show a plugin's own window. Uses the running copy
/// when a route runs the chain, otherwise loads one just for editing. When the
/// window closes, its settings are saved into the chain.
pub fn open_editor(bank: &Arc<Bank>, chain: &str, path: &[usize], id: Option<&str>) -> Result<Value, String> {
    let (cfg, revision) = find_cfg(bank, chain, path, id)?;
    if cfg.is_vst2() {
        return crate::vst2::live::open_editor(bank, chain, &cfg, revision);
    }
    if !cfg.is_plugin() {
        return Err(format!("step {path:?} in \"{chain}\" is not a plugin"));
    }
    let step = PluginStep::new(chain, &cfg).ok_or("the plugin step has no saved id")?;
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
                let uid = cfg.uid.to_ascii_uppercase();
                // Cache only: a miss must not start a scan on this HTTP
                // thread. A rescan (plugin list) fills the cache first.
                let info = scan::load_cache().find(&uid).filter(|p| Path::new(&p.path).exists()).ok_or_else(|| format!("plugin {uid} is not in the plugin list yet (rescan plugins first)"))?;
                let (st, ct) = (cfg.state.clone(), cfg.ctrl.clone());
                let uid_msg = uid.clone();
                let rate = edit_rate();
                let load_key = key.clone();
                let inst = on_ui_timeout(60, move || -> Result<Arc<Instance>, String> {
                    if let Some(inst) = standalone_inst(&load_key) {
                        return Ok(inst);
                    }
                    let i = Instance::load(Path::new(&info.path), &uid, rate)?;
                    apply(&i, &st, &ct)?;
                    i.start_processing()?;
                    Ok(remember_standalone(load_key, Arc::new(i)))
                })
                .ok_or_else(|| format!("{uid_msg} is still loading after 60 s (the plugin thread may be busy with a hung plugin)"))??;
                (inst, None)
            }
        }
    };
    let title = format!("{} - {}", inst.name, chain);
    let used_running = shared.is_some();
    let standalone_key = (!used_running).then(|| key.clone());
    let open_shared = shared.clone();
    let open_bank = Arc::clone(bank);
    let bank = Arc::clone(bank);
    let on_close: editor::OnClose = Box::new(move |i: &Arc<Instance>| {
        if let Some(s) = &shared {
            if s.editor_revision.compare_exchange(revision, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                let _ = s.harvested.lock().unwrap().take();
                i.edits.dirty.store(false, Ordering::Relaxed);
            }
        } else {
            forget_standalone(&key, i);
        }
        match i.state() {
            Ok((st, ct)) => {
                let (st, ct) = (b64(&st), if ct.is_empty() { String::new() } else { b64(&ct) });
                let h = state_hash(&st, &ct);
                let r = bank.update_editor(revision, |f| {
                    let e = step.effect_mut(f)?;
                    e.state = st;
                    e.ctrl = ct;
                    Ok(())
                });
                match r {
                    Ok(()) => {
                        if let Some(s) = &shared {
                            s.applied.store(h, Ordering::Relaxed);
                        }
                        crate::applog::info("plugins", format!("saved {}'s settings", i.name));
                    }
                    Err(e) => crate::applog::warn("plugins", format!("could not save {}'s settings: {e}", i.name)),
                }
                // Reconcile layout or controller changes, even while the chain is paused.
                if let Some(s) = &shared {
                    i.refresh_metadata();
                    schedule_reconcile(s, i);
                }
            }
            Err(e) => crate::applog::warn("plugins", e),
        }
    });
    let name = inst.name.clone();
    match on_ui_timeout(30, move || {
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
        let inst = match standalone_key {
            Some(key) => remember_standalone(key, inst),
            None => inst,
        };
        let opened = editor::open(inst, &title, true, on_close);
        if let Some(s) = open_shared.filter(|_| newly_bound && opened.is_err()) {
            if s.editor_revision.compare_exchange(revision, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                let _ = s.harvested.lock().unwrap().take();
            }
        }
        opened
    }) {
        Some(Ok(_)) => {}
        Some(Err(e)) => return Err(e),
        None => return Err(format!("{name}'s window did not answer in time (the plugin thread may be busy)")),
    }
    Ok(json!({"ok": true, "plugin": name, "running": used_running}))
}

/// The running browser preview of `uid`, once it has loaded (waiting up to
/// `max` for that).
fn preview_inst(uid: &str, max: Duration) -> Result<(Arc<Shared>, Arc<Instance>), String> {
    let t = std::time::Instant::now();
    loop {
        // The newest one: a replaced preview may still be on its way out.
        let s = live().into_iter().rev().find(|s| s.place.lock().unwrap().0 == crate::fx::PREVIEW && s.uid.eq_ignore_ascii_case(uid.trim()));
        if let Some(s) = s {
            let inst = s.inst.lock().unwrap().clone();
            if let Some(i) = inst {
                return Ok((s, i));
            }
            let e = s.error.text();
            if !e.is_empty() && !s.loading.load(Ordering::Acquire) {
                return Err(e);
            }
        }
        if t.elapsed() >= max {
            return Err("The plug-in being previewed has not loaded yet.".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Show the previewed plugin's own window. Closing it saves nothing.
pub fn open_preview(uid: &str) -> Result<Value, String> {
    let (s, inst) = preview_inst(uid, Duration::from_secs(20))?;
    let name = inst.name.clone();
    let title = format!("{name} - Preview");
    let on_close: editor::OnClose = Box::new(move |i: &Arc<Instance>| {
        i.refresh_metadata();
        schedule_reconcile(&s, i);
    });
    on_ui_timeout(30, move || editor::open(inst, &title, true, on_close)).ok_or_else(|| format!("{name}'s window did not answer in time (the plugin thread may be busy)"))??;
    Ok(json!({"ok": true, "plugin": name, "running": true}))
}

/// The previewed plugin's settings as they are now, encoded the way a chain
/// step keeps them (state, controller state).
pub fn preview_state(uid: &str) -> Result<(String, String), String> {
    let (_, inst) = preview_inst(uid, Duration::ZERO)?;
    let (st, ct) = on_ui_timeout(5, move || inst.state()).ok_or("The plug-in did not answer in time.")??;
    Ok((b64(&st), if ct.is_empty() { String::new() } else { b64(&ct) }))
}

/// Move a running plugin's own setting by name ("Play", "Bypass"), the way a
/// mapped key in Ableton does. `value` is 0 to 1, or None to flip it between
/// off and full. Returns the new 0-1 value.
pub fn set_param(chain: &str, path: &[usize], uid: &str, name: &str, value: Option<f64>) -> Result<f64, String> {
    let uid = uid.to_ascii_uppercase();
    let s = live()
        .into_iter()
        .find(|s| {
            let p = s.place.lock().unwrap();
            p.0.eq_ignore_ascii_case(chain) && p.1 == path && s.uid == uid
        })
        .ok_or("that plugin is not running (switch the mixer on first)")?;
    let inst = s.inst.lock().unwrap().clone().ok_or("that plugin is still loading")?;
    if inst.failed.load(Ordering::Relaxed) {
        return Err(format!("{} keeps failing, so its settings cannot be moved (toggle its step off and on to try it again)", inst.name));
    }
    let name = name.to_string();
    let r = on_ui_timeout(2, move || inst.set_param(&name, |now| value.unwrap_or(if now >= 0.5 { 0.0 } else { 1.0 })))
        .ok_or("the plugin did not answer in time")??;
    Ok(r.1)
}

/// Put the settings moved by keys back after a plugin loads, so a restart
/// keeps the tape stopped if it was stopped.
fn reapply(inst: &Instance, moved: &[(String, f32)]) {
    for (name, v) in moved {
        if let Err(e) = inst.set_param(name, |_| *v as f64) {
            crate::applog::warn("plugins", e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page and the plugin thread hold these locks while they read or
    /// load. The mix thread calls `configure`, so it may wait for none of them.
    #[test]
    fn configure_never_waits_for_a_lock() {
        let e = EffectCfg { kind: "plugin".into(), uid: "NOT-A-PLUGIN".into(), ..Default::default() };
        let mut fx = PluginFx::new("t", &[0], &e, 48_000.0, 2);
        fx.started = true;
        fx.shared.applied.store(state_hash("", ""), Ordering::Relaxed);
        let s = Arc::clone(&fx.shared);
        let (tx, rx) = std::sync::mpsc::channel();
        let place = s.place.lock().unwrap();
        let held = (s.error.hold(), s.want.lock().unwrap(), s.harvested.lock().unwrap(), s.inst.lock().unwrap());
        std::thread::spawn(move || {
            fx.configure(&e, &[3, 1]);
            let _ = fx.latency_samples();
            let _ = tx.send(fx);
        });
        let got = rx.recv_timeout(Duration::from_secs(2));
        drop(held);
        drop(place);
        let mut fx = got.expect("configure waited for a lock somebody else held");
        fx.process(&mut [0.0; 8]);
        assert_eq!(s.place.lock().unwrap().1, vec![3, 1], "the page is told the new place once the lock is free");
    }

    #[test]
    fn open_uses_the_clicked_id_even_when_another_copy_takes_its_place() {
        let mut file = crate::fx::seed();
        let copy = |id: &str| EffectCfg {
            kind: "plugin".into(),
            uid: "same-plugin".into(),
            id: id.into(),
            ..Default::default()
        };
        let chain = file.chains[0].name.clone();
        file.chains[0].effects = vec![copy("second"), copy("first")];
        let bank = Bank::new(file, None);
        assert_eq!(find_cfg(&bank, &chain, &[0], Some("first")).unwrap().0.id, "first");
        assert!(find_cfg(&bank, &chain, &[0], Some("gone")).is_err());
        assert_eq!(find_cfg(&bank, &chain, &[0], None).unwrap().0.id, "second");
    }

    #[test]
    fn the_loading_marker_names_one_plugin() {
        let t = marker_text(r"C:\Plugins\Thing.vst3", "ABC123", 42);
        assert!(marker_matches(&t, r"c:\plugins\thing.VST3", "abc123"));
        assert!(!marker_matches(&t, r"C:\Plugins\Other.vst3", "ABC123"));
        assert!(!marker_matches(&t, r"C:\Plugins\Thing.vst3", "OTHER"));
        assert!(!marker_matches("not json", r"C:\Plugins\Thing.vst3", "ABC123"));
        assert!(!marker_matches("{}", r"C:\Plugins\Thing.vst3", "ABC123"));
    }
}

/// POST /app/plugins/effect: switch any step (also inside groups) on or off.
pub fn set_on(bank: &Bank, chain: &str, path: &[usize], on: bool) -> Result<Value, String> {
    bank.update(|f| {
        let c = f.chains.iter_mut().find(|c| c.name.eq_ignore_ascii_case(chain)).ok_or_else(|| format!("there is no chain called \"{chain}\""))?;
        let e = effect_at(c, path).ok_or_else(|| format!("chain \"{chain}\" has no step at {path:?}"))?;
        e.on = on;
        Ok(())
    })?;
    Ok(json!({"ok": true}))
}
