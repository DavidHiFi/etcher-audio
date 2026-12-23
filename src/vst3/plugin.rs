//! One running plugin: its processing half (component), its settings half
//! (controller), how they are wired together, and how sound goes through it.
//!
//! Everything here except `Runner::process` must run on the plugin thread.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{ComPtr, ComWrapper};

use super::host::{note_event_with_id, Changes, Edits, EventList, Handler, HostApp, MemStream};
use super::module::{self, Module};
use super::parse_uid;
use crate::miditrack::{Ev, Timed};

pub const MAX_BLOCK: usize = 2048;

/// How many controller numbers a map holds: every CC (0-127), channel
/// aftertouch (128) and pitch bend (129), in VST3's numbering. VST3 has no
/// controller events, so the plugin says which setting each one moves,
/// through `IMidiMapping`, and the host turns messages into setting changes.
pub const NUM_CONTROLLERS: usize = 130;

/// For each MIDI channel and each controller number, the setting it moves.
pub type ControllerMap = [[Option<ParamID>; NUM_CONTROLLERS]; 16];

/// An empty controller map. Arrays this size have no `Default` impl, so
/// this builds one directly.
fn empty_controller_map() -> ControllerMap {
    [[None; NUM_CONTROLLERS]; 16]
}

/// When Etcher's shared plugin clock started. Every runner reads the same
/// clock, so rebuilding a chain (or toggling a step) does not restart a
/// tempo-synced effect at zero the way a per-runner counter did. Etcher has
/// no arrangement transport, so this is the honest minimum (F4): wall-clock
/// seconds since the first runner was made, the live tempo, and 4/4.
static TRANSPORT_START: OnceLock<Instant> = OnceLock::new();

fn transport_seconds() -> f64 {
    TRANSPORT_START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Project position for `secs` on the shared clock: (samples, quarter-note
/// position, quarter-note position inside the current 4/4 bar) at `tempo`.
fn transport_position(secs: f64, tempo: f64, rate: f64) -> (i64, f64, f64) {
    let rate = if rate > 0.0 && rate.is_finite() { rate } else { 48_000.0 };
    let tempo = if tempo > 0.0 && tempo.is_finite() { tempo } else { 120.0 };
    let secs = if secs >= 0.0 && secs.is_finite() { secs } else { 0.0 };
    let beats = secs * tempo / 60.0;
    ((secs * rate) as i64, beats, beats.rem_euclid(4.0))
}

/// Which setting a controller message moves. A plugin that only mapped
/// channel 1 gets every channel's controller there.
pub fn controller_param(map: &ControllerMap, channel: u8, ctrl: i16) -> Option<ParamID> {
    let k = usize::try_from(ctrl).ok().filter(|k| *k < NUM_CONTROLLERS)?;
    map[(channel & 15) as usize][k].or(map[0][k])
}

/// Where one of a plugin bus's channels takes its sound from in the chain
/// block. `None` is silence: a surround plugin in a stereo chain gets zeros
/// in the channels the chain does not have, never the right channel copied
/// into the centre, LFE and rears. A mono block goes to every channel.
pub fn input_src(plugin_ch: usize, buf_ch: usize, c: usize) -> Option<usize> {
    if c < buf_ch {
        Some(c)
    } else if buf_ch == 1 {
        Some(0)
    } else {
        let _ = plugin_ch;
        None
    }
}

/// Where one chain channel takes its sound from on a plugin's main output
/// bus. `None` is silence (the block channel is zeroed, not left holding
/// the dry input). A mono plugin puts its one channel everywhere.
pub fn output_src(out_main: usize, buf_ch: usize, c: usize) -> Option<usize> {
    let _ = buf_ch;
    if c < out_main {
        Some(c)
    } else if out_main == 1 {
        Some(0)
    } else {
        None
    }
}

/// One setting the plugin exposes, as cached on the plugin thread so the
/// API thread never has to call into the plugin to list them.
#[derive(Clone, Debug)]
pub struct CachedParam {
    pub id: ParamID,
    pub title: String,
}

/// The bus layout as last read from the plugin: channel counts per bus,
/// which buses are switched on, and which input bus (if any) is the
/// sidechain. Kept behind a lock because a restart reconcile can replace it
/// while a `Runner` still holds its own snapshot for the block it is on.
#[derive(Clone, Default)]
pub struct BusState {
    /// Channel count of each input and output bus; bus 0 is the main one.
    pub ins: Vec<i32>,
    pub outs: Vec<i32>,
    /// How many note input buses it has: an instrument has one.
    pub events_in: i32,
    pub in_active: Vec<bool>,
    pub out_active: Vec<bool>,
    /// Index of the first auxiliary input bus, fed from the chain's
    /// sidechain tap when one is picked. Buses past the main one that are
    /// not auxiliary stay off: their sound has nowhere to go in a chain.
    pub sidechain_in: Option<usize>,
}

pub struct Instance {
    pub name: String,
    pub uid: String,
    pub module: Arc<Module>,
    pub component: ComPtr<IComponent>,
    pub processor: ComPtr<IAudioProcessor>,
    pub controller: Option<ComPtr<IEditController>>,
    separate: bool,
    points: Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>,
    _host: ComWrapper<HostApp>,
    handler: ComWrapper<Handler>,
    pub edits: Arc<Edits>,
    pub rate: f64,
    buses: Mutex<BusState>,
    /// The settings its controllers move, refreshed on the plugin thread
    /// after load, every state apply and every restart flag that remaps them.
    pub controllers: Mutex<ControllerMap>,
    /// Setting list (id + title) as last read on the plugin thread.
    params: Mutex<Vec<CachedParam>>,
    params_cached: AtomicI32,
    editor_cached: AtomicBool,
    /// A step that half-worked (no window, a controller half that would not
    /// take its settings): shown to the owner instead of failing silently.
    warning: Mutex<String>,
    pub latency: AtomicU32,
    /// The tail it reports, in frames (0 when none, or when it never ends).
    pub tail: AtomicU32,
    /// Its own window is open.
    pub window: AtomicBool,
    /// Set when the processor keeps failing or hands back bad numbers; the
    /// runner then passes the sound through dry and says so.
    pub failed: AtomicBool,
    /// Note events and parameter changes the plugin itself produced, summed
    /// over every runner this instance has had. Counted so the plugin list
    /// can show them; routing MIDI onwards waits for a MIDI destination in
    /// the track model (F10).
    pub out_events_seen: AtomicU32,
    pub out_params_seen: AtomicU32,
    active: AtomicBool,
    processing: AtomicBool,
    /// Held by the audio thread while `process()` runs, and by every
    /// state/latency/parameter call the plugin thread makes (which also
    /// suspends processing first). A plugin's two halves share state that
    /// `process()` touches, so the two must never overlap: the runner
    /// try-locks and passes the block dry while a call holds it.
    pub lock: Mutex<()>,
}

impl Instance {
    /// Channel count of each input bus, as last read from the plugin.
    pub fn ins(&self) -> Vec<i32> {
        self.buses.lock().unwrap_or_else(|e| e.into_inner()).ins.clone()
    }

    /// Channel count of each output bus, as last read from the plugin.
    pub fn outs(&self) -> Vec<i32> {
        self.buses.lock().unwrap_or_else(|e| e.into_inner()).outs.clone()
    }

    /// How many note input buses the plugin has.
    pub fn events_in(&self) -> i32 {
        self.buses.lock().unwrap_or_else(|e| e.into_inner()).events_in
    }

    /// A snapshot of the bus layout, for a new `Runner`.
    pub fn bus_snapshot(&self) -> BusState {
        self.buses.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The last half-failure worth showing the owner, if any.
    pub fn warning(&self) -> String {
        self.warning.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_warning(&self, w: impl Into<String>) {
        *self.warning.lock().unwrap_or_else(|e| e.into_inner()) = w.into();
    }

    /// Add to the warning instead of replacing it, so a later half-failure
    /// does not hide an earlier one.
    fn append_warning(&self, w: impl Into<String>) {
        let w: String = w.into();
        let mut g = self.warning.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_empty() {
            *g = w;
        } else {
            g.push_str("; ");
            g.push_str(&w);
        }
    }

    fn guard(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stop `process()` calls. The instance lock must already be held.
    fn suspend_locked(&self) {
        if self.processing.swap(false, Ordering::AcqRel) {
            unsafe {
                self.processor.setProcessing(0);
            }
        }
    }

    // VST3's setProcessing is a notification. Some working processors
    // (including kHs Tape Stop) do not acknowledge it. The host still has
    // to deliver process() blocks. Runner checks the actual result and
    // samples on every block, and bypasses a failing processor.
    fn resume_locked(&self, was: bool) {
        if was && self.active.load(Ordering::Relaxed) && !self.processing.load(Ordering::Relaxed) {
            unsafe { self.processor.setProcessing(1); }
            self.processing.store(true, Ordering::Release);
        }
    }

    /// Run `f` with processing suspended: takes the instance lock (waiting
    /// for the current audio block to finish) and switches the processor
    /// off first, as VST3 requires for state and latency calls. The plugin
    /// thread is the expected caller; the audio thread never blocks here.
    pub fn with_suspended<R>(&self, f: impl FnOnce() -> R) -> R {
        let _g = self.guard();
        let was = self.processing.load(Ordering::Relaxed);
        self.suspend_locked();
        let r = f();
        self.resume_locked(was);
        r
    }

    /// Switch processing on or off (bypass and reload paths). Plugin thread.
    pub fn set_processing(&self, on: bool) -> Result<(), String> {
        let _g = self.guard();
        if on {
            if !self.active.load(Ordering::Relaxed) {
                return Err(format!("{} is not active", self.name));
            }
            self.resume_locked(true);
        } else {
            self.suspend_locked();
        }
        Ok(())
    }

    /// Switch processing on after load. Saved settings are applied while the
    /// processor is still off, so the first state never races `process()`.
    pub fn start_processing(&self) -> Result<(), String> {
        self.set_processing(true)
    }
}

unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

fn stream(bytes: Vec<u8>) -> (ComWrapper<MemStream>, ComPtr<IBStream>) {
    let w = ComWrapper::new(MemStream::with(bytes));
    let p = w.to_com_ptr::<IBStream>().expect("stream");
    (w, p)
}

const AUDIO: MediaType = MediaTypes_::kAudio as MediaType;
const EVENT: MediaType = MediaTypes_::kEvent as MediaType;
const IN: BusDirection = BusDirections_::kInput as BusDirection;
const OUT: BusDirection = BusDirections_::kOutput as BusDirection;

impl Instance {
    /// Load class `uid` from the plugin at `path`, ready to process at `rate`.
    pub fn load(path: &Path, uid: &str, rate: f64) -> Result<Instance, String> {
        let cid = parse_uid(uid).ok_or_else(|| format!("\"{uid}\" is not a plugin id"))?;
        let module = module::load(path)?;
        let name = module.classes().into_iter().find(|c| c.uid.eq_ignore_ascii_case(uid)).map(|c| c.name).unwrap_or_else(|| uid.to_string());
        let host = ComWrapper::new(HostApp);
        let host_unknown = host.to_com_ptr::<FUnknown>().expect("host");
        unsafe {
            if let Some(f3) = module.factory.cast::<IPluginFactory3>() {
                f3.setHostContext(host_unknown.as_ptr());
            }
            let component: ComPtr<IComponent> = module.create(&cid).ok_or_else(|| format!("{name}: the plugin would not create its sound part"))?;
            if component.initialize(host_unknown.as_ptr()) != kResultOk {
                return Err(format!("{name}: the plugin would not start (it may need its own login or licence)"));
            }
            let processor = match component.cast::<IAudioProcessor>() {
                Some(p) => p,
                None => {
                    component.terminate();
                    return Err(format!("{name} does not process sound"));
                }
            };
            // The settings half is either the same object or a second class.
            // A half that will not start does not fail the load (the sound
            // half still runs), but it is remembered as a warning so the
            // plugin list can say why there is no window or knob surface.
            let mut warn: Vec<String> = Vec::new();
            let (controller, separate) = match component.cast::<IEditController>() {
                Some(c) => (Some(c), false),
                None => {
                    let mut ccid: TUID = [0; 16];
                    let got_id = component.getControllerClassId(&mut ccid) == kResultOk;
                    let c = got_id.then(|| module.create::<IEditController>(&ccid)).flatten();
                    match c {
                        Some(c) if c.initialize(host_unknown.as_ptr()) == kResultOk => (Some(c), true),
                        Some(_) => {
                            warn.push(format!("{name}'s settings half would not start: it has no window here"));
                            (None, false)
                        }
                        None => {
                            if got_id {
                                warn.push(format!("{name}'s settings half could not be made: it has no window here"));
                            }
                            (None, false)
                        }
                    }
                }
            };
            let mut points = None;
            if separate {
                if let (Some(a), Some(b)) = (component.cast::<IConnectionPoint>(), controller.as_ref().and_then(|c| c.cast::<IConnectionPoint>())) {
                    if a.connect(b.as_ptr()) != kResultOk || b.connect(a.as_ptr()) != kResultOk {
                        warn.push(format!("{name}'s two halves are not connected: knob moves may not reach its sound"));
                    } else {
                        points = Some((a, b));
                    }
                } else {
                    warn.push(format!("{name}'s two halves could not be connected: knob moves may not reach its sound"));
                }
            }
            let edits = Arc::new(Edits::default());
            let handler = ComWrapper::new(Handler { edits: Arc::clone(&edits) });
            if let Some(c) = &controller {
                match handler.to_com_ptr::<IComponentHandler>() {
                    Some(h) if c.setComponentHandler(h.as_ptr()) == kResultOk => {}
                    _ => warn.push(format!("{name} would not take the host's edit handler: its window cannot report knob moves")),
                }
            }
            let has_controller = controller.is_some();
            let mut me = Instance {
                name,
                uid: super::uid_string(&cid),
                module,
                component,
                processor,
                controller,
                separate,
                points,
                _host: host,
                handler,
                edits,
                rate,
                buses: Mutex::new(BusState::default()),
                controllers: Mutex::new(empty_controller_map()),
                params: Mutex::new(Vec::new()),
                params_cached: AtomicI32::new(0),
                editor_cached: AtomicBool::new(has_controller),
                warning: Mutex::new(warn.join("; ")),
                latency: AtomicU32::new(0),
                tail: AtomicU32::new(0),
                window: AtomicBool::new(false),
                failed: AtomicBool::new(false),
                out_events_seen: AtomicU32::new(0),
                out_params_seen: AtomicU32::new(0),
                active: AtomicBool::new(false),
                processing: AtomicBool::new(false),
                lock: Mutex::new(()),
            };
            // A combined plug-in already owns its state. Only a separate
            // controller needs a copy of the processor's settings.
            if let Some(c) = me.controller.as_ref().filter(|_| me.separate) {
                if let Ok(p) = me.component_state() {
                    let (_w, s) = stream(p);
                    if c.setComponentState(s.as_ptr()) != kResultOk {
                        me.append_warning(format!("{}'s settings window did not take its starting settings", me.name));
                    }
                }
            }
            // Buses are read and switched on, processing is set up, but the
            // processor does not start yet: the caller applies the saved
            // settings first and only then calls `start_processing`, so no
            // state call ever races `process()`.
            me.buses()?;
            me.activate()?;
            me.refresh_metadata();
            Ok(me)
        }
    }

    /// Read (on the plugin thread) which setting every controller moves:
    /// all CCs, channel aftertouch and pitch bend, per channel. A preset or
    /// a restart flag can remap them, so this runs again after every state
    /// apply and reconcile, not only at load.
    unsafe fn map_controllers(&self) -> ControllerMap {
        let mut map = empty_controller_map();
        let Some(m) = self.controller.as_ref().and_then(|c| c.cast::<IMidiMapping>()) else { return map };
        for (ch, row) in map.iter_mut().enumerate() {
            for (k, slot) in row.iter_mut().enumerate() {
                let mut id: ParamID = 0;
                if m.getMidiControllerAssignment(0, ch as i16, k as i16, &mut id) == kResultOk {
                    *slot = Some(id);
                }
            }
        }
        map
    }

    /// Re-read the controller map and the cached parameter list, with
    /// processing suspended. Callers on other threads read the caches
    /// instead of calling into the plugin.
    pub fn refresh_metadata(&self) {
        self.with_suspended(|| self.refresh_metadata_locked());
    }

    /// `refresh_metadata` for callers that already hold the suspension.
    fn refresh_metadata_locked(&self) {
        let map = unsafe { self.map_controllers() };
        *self.controllers.lock().unwrap_or_else(|e| e.into_inner()) = map;
        self.refresh_param_cache();
    }

    /// Re-read the parameter list (id + title) and counts. Plugin thread.
    fn refresh_param_cache(&self) {
        let mut list: Vec<CachedParam> = Vec::new();
        if let Some(c) = &self.controller {
            unsafe {
                for i in 0..c.getParameterCount() {
                    let mut info: ParameterInfo = std::mem::zeroed();
                    if c.getParameterInfo(i, &mut info) != kResultOk {
                        continue;
                    }
                    let t: Vec<u16> = info.title.iter().map(|&x| x as u16).take_while(|&x| x != 0).collect();
                    list.push(CachedParam { id: info.id, title: String::from_utf16_lossy(&t).trim().to_string() });
                }
            }
        }
        self.params_cached.store(list.len() as i32, Ordering::Relaxed);
        self.editor_cached.store(self.controller.is_some(), Ordering::Relaxed);
        *self.params.lock().unwrap_or_else(|e| e.into_inner()) = list;
    }

    /// The cached parameter list (id + title), last read on the plugin
    /// thread. Safe to call from anywhere.
    pub fn params(&self) -> Vec<CachedParam> {
        self.params.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Read the bus layout, pick which buses run, and switch them on (or
    /// off). Only the main input/output pair and the first note bus run
    /// until a sidechain tap asks for the sidechain bus; extra output buses
    /// stay off because a chain has nowhere to route them yet, and they are
    /// passed with zero channels rather than as silent live buses. A main
    /// bus that will not switch on fails the load.
    unsafe fn read_buses(&self) -> Result<BusState, String> {
        let n_in = self.component.getBusCount(AUDIO, IN).max(0) as usize;
        let n_out = self.component.getBusCount(AUDIO, OUT).max(0) as usize;
        if n_out == 0 {
            return Err(format!("{} has no sound output", self.name));
        }
        let current = |dir, i: usize| {
            let mut a: SpeakerArrangement = 0;
            self.processor.getBusArrangement(dir, i as i32, &mut a);
            a
        };
        let stereo = SpeakerArr::kStereo;
        let mut ins: Vec<SpeakerArrangement> = (0..n_in).map(|i| if i == 0 { stereo } else { current(IN, i) }).collect();
        let mut outs: Vec<SpeakerArrangement> = (0..n_out).map(|i| if i == 0 { stereo } else { current(OUT, i) }).collect();
        if self.processor.setBusArrangements(ins.as_mut_ptr(), n_in as i32, outs.as_mut_ptr(), n_out as i32) != kResultOk {
            // It said no to stereo: keep whatever it chose (often mono).
            ins = (0..n_in).map(|i| current(IN, i)).collect();
            outs = (0..n_out).map(|i| current(OUT, i)).collect();
        } else {
            ins = (0..n_in).map(|i| current(IN, i)).collect();
            outs = (0..n_out).map(|i| current(OUT, i)).collect();
        }
        // The sidechain is the first auxiliary input bus; a bus named for it
        // counts too, and failing both, the second input bus is the usual
        // place a compressor listens.
        let mut sidechain_in: Option<usize> = None;
        let mut named: Option<usize> = None;
        for i in 1..n_in {
            let mut info: BusInfo = std::mem::zeroed();
            if self.component.getBusInfo(AUDIO, IN, i as i32, &mut info) != kResultOk {
                continue;
            }
            if info.busType == BusTypes_::kAux as BusType && sidechain_in.is_none() {
                sidechain_in = Some(i);
            }
            let name: Vec<u16> = info.name.iter().map(|&x| x as u16).take_while(|&x| x != 0).collect();
            if String::from_utf16_lossy(&name).to_ascii_lowercase().contains("sidechain") && named.is_none() {
                named = Some(i);
            }
        }
        if sidechain_in.is_none() {
            sidechain_in = named.or_else(|| (n_in > 1).then_some(1));
        }
        // Keep the sidechain switched on across a re-read if it already was.
        let prev_on = {
            let old = self.buses.lock().unwrap_or_else(|e| e.into_inner());
            old.sidechain_in.and_then(|i| old.in_active.get(i).copied()).unwrap_or(false)
        };
        let events_in = self.component.getBusCount(EVENT, IN).max(0);
        let mut st = BusState {
            ins: ins.iter().map(|a| a.count_ones() as i32).collect(),
            outs: outs.iter().map(|a| a.count_ones() as i32).collect(),
            events_in,
            in_active: vec![false; n_in],
            out_active: vec![false; n_out],
            sidechain_in,
        };
        if n_in > 0 {
            st.in_active[0] = true;
        }
        if let Some(i) = sidechain_in {
            st.in_active[i] = prev_on;
        }
        st.out_active[0] = true;
        let mut ev_active = vec![false; events_in.max(0) as usize];
        if !ev_active.is_empty() {
            ev_active[0] = true;
        }
        for i in 0..n_in {
            let r = self.component.activateBus(AUDIO, IN, i as i32, st.in_active[i] as TBool);
            if i == 0 && r != kResultOk {
                return Err(format!("{} would not switch on its sound input", self.name));
            }
        }
        for i in 0..n_out {
            let r = self.component.activateBus(AUDIO, OUT, i as i32, st.out_active[i] as TBool);
            if i == 0 && r != kResultOk {
                return Err(format!("{} would not switch on its sound output", self.name));
            }
        }
        // An instrument's notes come in on its first note bus.
        for i in 0..events_in {
            let r = self.component.activateBus(EVENT, IN, i, ev_active[i as usize] as TBool);
            if i == 0 && r != kResultOk {
                return Err(format!("{} would not switch on its note input", self.name));
            }
        }
        Ok(st)
    }

    unsafe fn buses(&mut self) -> Result<(), String> {
        let st = self.read_buses()?;
        *self.buses.lock().unwrap_or_else(|e| e.into_inner()) = st;
        Ok(())
    }

    unsafe fn setup_processing(&self) -> Result<(), String> {
        let mut setup = ProcessSetup {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            maxSamplesPerBlock: MAX_BLOCK as i32,
            sampleRate: self.rate,
        };
        if self.processor.canProcessSampleSize(SymbolicSampleSizes_::kSample32 as i32) != kResultOk {
            return Err(format!("{} cannot work in 32-bit float", self.name));
        }
        if self.processor.setupProcessing(&mut setup) != kResultOk {
            return Err(format!("{} refused {} Hz", self.name, self.rate));
        }
        Ok(())
    }

    /// Set the plugin up and switch its component on. Processing itself
    /// starts later (`start_processing`), after the first saved settings
    /// have been applied with the processor still off.
    unsafe fn activate(&mut self) -> Result<(), String> {
        self.setup_processing()?;
        if self.component.setActive(1) != kResultOk {
            return Err(format!("{} would not switch on", self.name));
        }
        self.active.store(true, Ordering::Release);
        self.latency.store(self.processor.getLatencySamples(), Ordering::Relaxed);
        Ok(())
    }

    /// Whether the sidechain input bus is switched on right now, as last
    /// set on the plugin thread.
    pub fn sidechain_active(&self) -> bool {
        let st = self.buses.lock().unwrap_or_else(|e| e.into_inner());
        st.sidechain_in.and_then(|i| st.in_active.get(i).copied()).unwrap_or(false)
    }

    /// Switch the picked sidechain input bus on or off, suspending first.
    /// Plugin thread expected; takes the instance lock either way.
    pub fn set_sidechain_active(&self, on: bool) {
        let idx = {
            let st = self.buses.lock().unwrap_or_else(|e| e.into_inner());
            st.sidechain_in.filter(|&i| st.in_active.get(i).copied().unwrap_or(false) != on)
        };
        let Some(i) = idx else { return };
        self.with_suspended(|| unsafe {
            self.component.activateBus(AUDIO, IN, i as i32, on as TBool);
        });
        let mut st = self.buses.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = st.in_active.get_mut(i) {
            *slot = on;
        }
    }

    /// Fold restart flags the plugin raised into the running instance:
    /// re-read buses and arrangements (re-running setup for a reload or IO
    /// change), refresh the controller map for a remap, refresh the cached
    /// parameter list for title/value changes, and re-read latency. Runs on
    /// the plugin thread under the instance lock with processing suspended.
    /// Returns true when the bus layout may have changed and the caller
    /// should publish a fresh `Runner`.
    pub fn reconcile(&self, flags: u32) -> Result<bool, String> {
        const RELOAD: u32 = RestartFlags_::kReloadComponent as u32;
        const IO: u32 = (RestartFlags_::kIoChanged | RestartFlags_::kRoutingInfoChanged) as u32;
        const REMAP: u32 = (RestartFlags_::kMidiCCAssignmentChanged | RestartFlags_::kParamIDMappingChanged) as u32;
        const PARAMS: u32 = (RestartFlags_::kParamTitlesChanged | RestartFlags_::kParamValuesChanged | RestartFlags_::kParamIDMappingChanged) as u32;
        let rebuild = flags & (RELOAD | IO) != 0;
        let _g = self.guard();
        let was = self.processing.load(Ordering::Relaxed);
        self.suspend_locked();
        let r = (|| -> Result<(), String> {
            unsafe {
                if rebuild {
                    if self.active.swap(false, Ordering::AcqRel) && self.component.setActive(0) != kResultOk {
                        // Keep going: re-reading the buses below is the
                        // point of the exercise even if the switch-off
                        // grumbled.
                    }
                    let st = self.read_buses()?;
                    *self.buses.lock().unwrap_or_else(|e| e.into_inner()) = st;
                    self.setup_processing()?;
                    if self.component.setActive(1) != kResultOk {
                        return Err(format!("{} would not switch back on after a layout change", self.name));
                    }
                    self.active.store(true, Ordering::Release);
                }
                if flags & REMAP != 0 || rebuild {
                    let map = self.map_controllers();
                    *self.controllers.lock().unwrap_or_else(|e| e.into_inner()) = map;
                }
                if flags & PARAMS != 0 || rebuild {
                    self.refresh_param_cache();
                }
                self.latency.store(self.processor.getLatencySamples(), Ordering::Relaxed);
                self.edits.latency_changed.store(false, Ordering::Relaxed);
            }
            Ok(())
        })();
        if r.is_ok() {
            self.resume_locked(was);
        } else if was && self.active.load(Ordering::Relaxed) {
            // A half-finished reload: try to leave it processing again.
            self.resume_locked(true);
        }
        r.map(|()| rebuild)
    }

    /// Read the latency again if the plugin said it changed. Suspended.
    pub fn refresh_latency(&self) -> u32 {
        if self.edits.latency_changed.swap(false, Ordering::Relaxed) {
            self.force_latency();
        }
        self.latency.load(Ordering::Relaxed)
    }

    /// Read the latency now, whether or not the plugin said it changed.
    /// Saved settings applied after load can switch oversampling (and with
    /// it the true delay) without ever raising the changed flag. Suspended,
    /// so it never overlaps `process()`.
    pub fn force_latency(&self) -> u32 {
        self.with_suspended(|| {
            let l = unsafe { self.processor.getLatencySamples() };
            self.latency.store(l, Ordering::Relaxed);
            let t = unsafe { self.processor.getTailSamples() };
            self.tail.store(if t == u32::MAX { 0 } else { t }, Ordering::Relaxed);
            self.edits.latency_changed.store(false, Ordering::Relaxed);
            l
        })
    }

    fn component_state_raw(&self) -> Result<Vec<u8>, String> {
        let (w, s) = stream(Vec::new());
        if unsafe { self.component.getState(s.as_ptr()) } != kResultOk {
            return Err(format!("{} would not hand over its settings", self.name));
        }
        Ok(w.bytes())
    }

    pub fn component_state(&self) -> Result<Vec<u8>, String> {
        self.with_suspended(|| self.component_state_raw())
    }

    fn controller_state_raw(&self) -> Vec<u8> {
        let Some(c) = &self.controller else { return Vec::new() };
        if !self.separate {
            return Vec::new();
        }
        let (w, s) = stream(Vec::new());
        if unsafe { c.getState(s.as_ptr()) } != kResultOk {
            return Vec::new();
        }
        w.bytes()
    }

    pub fn controller_state(&self) -> Vec<u8> {
        self.with_suspended(|| self.controller_state_raw())
    }

    /// Both halves' settings: (processor, controller), read suspended so the
    /// plugin's own state never changes under the read.
    pub fn state(&self) -> Result<(Vec<u8>, Vec<u8>), String> {
        self.with_suspended(|| Ok((self.component_state_raw()?, self.controller_state_raw())))
    }

    /// Apply saved settings with processing suspended. The processor half
    /// failing is an error; a controller half that will not take its share
    /// sets a warning and keeps `dirty` set (the save is not clean), but the
    /// sound half has still taken the preset. Either way the controller map
    /// and parameter cache are re-read afterwards, because a preset can
    /// remap both.
    pub fn set_state(&self, processor: &[u8], controller: &[u8]) -> Result<(), String> {
        let full = self.with_suspended(|| -> Result<bool, String> {
            let mut full = true;
            unsafe {
                if !processor.is_empty() {
                    let (_w, s) = stream(processor.to_vec());
                    if self.component.setState(s.as_ptr()) != kResultOk {
                        return Err(format!("{} did not accept its saved settings", self.name));
                    }
                    if let Some(c) = self.controller.as_ref().filter(|_| self.separate) {
                        let (_w, s) = stream(processor.to_vec());
                        if c.setComponentState(s.as_ptr()) != kResultOk {
                            full = false;
                            self.set_warning(format!("{}'s settings window did not take the processor's settings", self.name));
                        }
                    }
                }
                if !controller.is_empty() {
                    if let Some(c) = &self.controller {
                        let (_w, s) = stream(controller.to_vec());
                        if c.setState(s.as_ptr()) != kResultOk {
                            full = false;
                            self.set_warning(format!("{}'s settings window did not accept its saved settings", self.name));
                        }
                    }
                }
            }
            self.refresh_metadata_locked();
            Ok(full)
        })?;
        if full {
            self.edits.dirty.store(false, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Number of settings the plugin exposes, from the cache refreshed on
    /// the plugin thread. Safe — and cheap — to call from anywhere.
    pub fn param_count(&self) -> i32 {
        self.params_cached.load(Ordering::Relaxed)
    }

    pub fn has_editor(&self) -> bool {
        self.editor_cached.load(Ordering::Relaxed)
    }

    /// Move one setting by parameter id, with the suspension already taken.
    /// A connection point carries private plug-in messages, not a guarantee
    /// of parameter delivery. Host edits go to the processor on the next
    /// block as well as to the edit controller.
    fn apply_param_locked(&self, id: ParamID, value: f64) -> Result<f64, String> {
        let v = value.clamp(0.0, 1.0);
        let c = self.controller.as_ref().ok_or_else(|| format!("{} has no settings to move", self.name))?;
        unsafe {
            c.setParamNormalized(id, v);
        }
        self.edits.queue.lock().unwrap_or_else(|e| e.into_inner()).push((id, v));
        Ok(v)
    }

    /// Set one setting by parameter id to a 0-1 value, suspended. Plugin
    /// thread expected.
    pub fn set_param_id(&self, id: ParamID, value: f64) -> Result<f64, String> {
        self.with_suspended(|| self.apply_param_locked(id, value))
    }

    /// Move one of the plugin's own settings, found by its name ("Play"), the
    /// way a mapped knob in Ableton does: `to` picks the new 0-1 value from
    /// the current one. The sound half hears it on the next block. Returns the
    /// setting's name and its new value. Plugin thread. Prefer
    /// `set_param_id` where the id is known: titles can repeat per band.
    pub fn set_param(&self, want: &str, to: impl Fn(f64) -> f64) -> Result<(String, f64), String> {
        let mut list = self.params();
        if list.is_empty() && self.controller.is_some() {
            self.refresh_metadata();
            list = self.params();
        }
        let Some(p) = list.into_iter().find(|p| p.title.eq_ignore_ascii_case(want.trim())) else {
            let mut names: Vec<String> = self.params().into_iter().map(|p| p.title).collect();
            names.truncate(12);
            return Err(format!("{} has no setting called \"{want}\" (it has {})", self.name, names.join(", ")));
        };
        let v = self.with_suspended(|| -> Result<f64, String> {
            let c = self.controller.as_ref().ok_or_else(|| format!("{} has no settings to move", self.name))?;
            let now = unsafe { c.getParamNormalized(p.id) };
            self.apply_param_locked(p.id, to(now))
        })?;
        Ok((p.title, v))
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            // Wait for any audio block in flight, then switch off under the
            // same lock every state call takes. Locked by field, not via
            // `guard()`, so taking `points` and clearing `controller`
            // below stay disjoint from the lock borrow.
            let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            self.processing.store(false, Ordering::Relaxed);
            if self.active.swap(false, Ordering::AcqRel) {
                self.processor.setProcessing(0);
                self.component.setActive(0);
            }
            if let Some((a, b)) = self.points.take() {
                a.disconnect(b.as_ptr());
                b.disconnect(a.as_ptr());
            }
            if let Some(c) = &self.controller {
                c.setComponentHandler(std::ptr::null_mut());
                if self.separate {
                    c.terminate();
                }
            }
            self.controller = None;
            self.component.terminate();
        }
        let _ = &self.handler;
    }
}

// ---------------------------------------------------------------- audio side

/// The audio thread's half: buffers and the per-block call into the plugin.
/// The bus layout is snapshotted at construction, so a reconcile that
/// re-reads the buses publishes a fresh runner instead of mutating the one
/// this thread is inside.
pub struct Runner {
    pub inst: Arc<Instance>,
    ins: Vec<Vec<f32>>,
    outs: Vec<Vec<f32>>,
    in_ptrs: Vec<*mut f32>,
    out_ptrs: Vec<*mut f32>,
    in_bus: Vec<AudioBusBuffers>,
    out_bus: Vec<AudioBusBuffers>,
    in_counts: Vec<i32>,
    out_counts: Vec<i32>,
    in_active: Vec<bool>,
    out_active: Vec<bool>,
    sidechain_in: Option<usize>,
    events_in: i32,
    /// This block's sidechain sound (interleaved, chain channels), handed
    /// over by the chain step before `process_events`.
    sc_buf: Vec<f32>,
    /// Notes currently sounding inside the plugin: (channel, pitch, id).
    held: Vec<(u8, u8, i16)>,
    next_note: i16,
    in_changes: ComWrapper<Changes>,
    out_changes: ComWrapper<Changes>,
    events: ComWrapper<EventList>,
    out_events: ComWrapper<EventList>,
    scratch_events: Vec<Event>,
    scratch_params: Vec<(u32, f64)>,
    /// Events and parameter changes the plugin itself produced. Counted
    /// (and drained) every block; routing MIDI onwards lands with the
    /// track model, which has no MIDI destination yet.
    pub out_events_seen: u32,
    pub out_params_seen: u32,
    bad_blocks: u32,
    /// Parameter changes dropped for lack of queue room, last seen and
    /// already-warned, so a flooding plugin is logged once, not per block.
    dropped_seen: u32,
    dropped_warned: bool,
    ctx: ProcessContext,
    pub failed: bool,
}

unsafe impl Send for Runner {}

impl Runner {
    pub fn new(inst: Arc<Instance>) -> Self {
        let snap = inst.bus_snapshot();
        let n_in: usize = snap.ins.iter().map(|c| (*c).max(0) as usize).sum();
        let n_out: usize = snap.outs.iter().map(|c| (*c).max(0) as usize).sum();
        let mut ctx: ProcessContext = unsafe { std::mem::zeroed() };
        ctx.sampleRate = inst.rate;
        ctx.tempo = crate::fx::tempo_bpm() as f64;
        ctx.timeSigNumerator = 4;
        ctx.timeSigDenominator = 4;
        ctx.state = ProcessContext_::StatesAndFlags_::kTempoValid as u32 | ProcessContext_::StatesAndFlags_::kTimeSigValid as u32 | ProcessContext_::StatesAndFlags_::kContTimeValid as u32;
        let out_events = ComWrapper::new(EventList::default());
        out_events.set_writable(true);
        Self {
            ins: vec![vec![0.0; MAX_BLOCK]; n_in],
            outs: vec![vec![0.0; MAX_BLOCK]; n_out],
            in_ptrs: vec![std::ptr::null_mut(); n_in],
            out_ptrs: vec![std::ptr::null_mut(); n_out],
            in_bus: Vec::with_capacity(snap.ins.len()),
            out_bus: Vec::with_capacity(snap.outs.len()),
            in_counts: snap.ins,
            out_counts: snap.outs,
            in_active: snap.in_active,
            out_active: snap.out_active,
            sidechain_in: snap.sidechain_in,
            events_in: snap.events_in,
            sc_buf: Vec::new(),
            held: Vec::new(),
            next_note: 1,
            in_changes: ComWrapper::new(Changes::default()),
            out_changes: ComWrapper::new(Changes::default()),
            events: ComWrapper::new(EventList::default()),
            out_events,
            scratch_events: Vec::with_capacity(crate::miditrack::MAX_EVENTS),
            scratch_params: Vec::with_capacity(128),
            out_events_seen: 0,
            out_params_seen: 0,
            bad_blocks: 0,
            dropped_seen: 0,
            dropped_warned: false,
            ctx,
            failed: false,
            inst,
        }
    }

    /// Hand this block's sidechain sound to the runner, to be fed into the
    /// sidechain input bus on the next `process_events`. An empty block
    /// switches that bus back off in what the plugin is given.
    pub fn set_sidechain(&mut self, buf: &[f32]) {
        self.sc_buf.clear();
        self.sc_buf.extend_from_slice(buf);
        if let Some(i) = self.sidechain_in {
            if let Some(slot) = self.in_active.get_mut(i) {
                *slot = !buf.is_empty();
            }
        }
    }

    /// Are any notes sounding inside the plugin right now?
    pub fn has_held_notes(&self) -> bool {
        !self.held.is_empty()
    }

    /// Note-offs for every sounding note, for the bypass cleanup: a note-on
    /// whose off never arrived (the step was switched off) would otherwise
    /// sound inside the plugin for ever.
    pub fn held_offs(&self, out: &mut Vec<Timed>) {
        out.extend(self.held.iter().take(crate::miditrack::MAX_EVENTS).map(|&(ch, pitch, _)| Timed { offset: 0, ev: Ev::NoteOff { ch, pitch, vel: 64 } }));
    }

    fn wire(&mut self) {
        for (p, b) in self.in_ptrs.iter_mut().zip(self.ins.iter_mut()) {
            *p = b.as_mut_ptr();
        }
        for (p, b) in self.out_ptrs.iter_mut().zip(self.outs.iter_mut()) {
            *p = b.as_mut_ptr();
        }
        // A bus that is not switched on goes in with zero channels, never as
        // a silent buffer dressed up as a live bus.
        let bus = |counts: &[i32], active: &[bool], ptrs: &mut Vec<*mut f32>, out: &mut Vec<AudioBusBuffers>| {
            out.clear();
            let mut at = 0usize;
            for (i, &c) in counts.iter().enumerate() {
                let c = c.max(0) as usize;
                let mut b: AudioBusBuffers = unsafe { std::mem::zeroed() };
                b.numChannels = if active.get(i).copied().unwrap_or(false) { c as i32 } else { 0 };
                b.__field0.channelBuffers32 = if ptrs.is_empty() { std::ptr::null_mut() } else { unsafe { ptrs.as_mut_ptr().add(at) } };
                at += c;
                out.push(b);
            }
        };
        bus(&self.in_counts, &self.in_active, &mut self.in_ptrs, &mut self.in_bus);
        bus(&self.out_counts, &self.out_active, &mut self.out_ptrs, &mut self.out_bus);
    }

    /// Run interleaved sound with `ch` channels through the plugin in place.
    /// Mono goes in as the same sound on both sides and comes back as the mix.
    pub fn process(&mut self, buf: &mut [f32], ch: usize) {
        self.process_events(buf, ch, &[]);
    }

    /// Like `process`, with the notes and controllers that arrive during this
    /// block. `events` are in time order, each `offset` counted in frames from
    /// the start of `buf`; a long block is cut in pieces and every piece gets
    /// its own events with the offset counted from its own start.
    pub fn process_events(&mut self, buf: &mut [f32], ch: usize, events: &[Timed]) {
        if self.failed || ch == 0 {
            return;
        }
        // While a state/latency call holds the instance (suspended on the
        // plugin thread), the sound passes through dry rather than racing
        // it inside the plugin. The call is short, so this is a block here
        // and there, not a dropout.
        // Guard held through a clone of the instance Arc, so the lock
        // borrow does not tie up `self` while `wire()` needs it mutably.
        let inst = Arc::clone(&self.inst);
        let Ok(_g) = inst.lock.try_lock() else { return };
        let frames = buf.len() / ch;
        let start_secs = transport_seconds();
        let rate = if self.inst.rate > 0.0 { self.inst.rate } else { 48_000.0 };
        let in_main = *self.in_counts.first().unwrap_or(&0) as usize;
        let out_main = *self.out_counts.first().unwrap_or(&0) as usize;
        let mut done = 0;
        let mut next = 0;
        while done < frames {
            let n = (frames - done).min(MAX_BLOCK);
            let block = &mut buf[done * ch..(done + n) * ch];
            for b in self.ins.iter_mut() {
                b[..n].fill(0.0);
            }
            for b in self.outs.iter_mut() {
                b[..n].fill(0.0);
            }
            for c in 0..in_main {
                let Some(src) = input_src(in_main, ch, c) else { continue };
                for (f, x) in self.ins[c][..n].iter_mut().enumerate() {
                    *x = block[f * ch + src];
                }
            }
            // The sidechain tap, into its own input bus.
            if let Some(bus) = self.sidechain_in {
                if self.in_active.get(bus).copied().unwrap_or(false) {
                    let sc_ch = *self.in_counts.get(bus).unwrap_or(&0) as usize;
                    let start: usize = self.in_counts[..bus].iter().map(|c| (*c).max(0) as usize).sum();
                    for c in 0..sc_ch {
                        let Some(src) = input_src(sc_ch, ch, c) else { continue };
                        if let Some(dst) = self.ins.get_mut(start + c) {
                            for f in 0..n {
                                dst[f] = self.sc_buf.get(f * ch + src).copied().unwrap_or(0.0);
                            }
                        }
                    }
                }
            }
            // Knob moves from the plugin's window since the last block.
            self.in_changes.clear();
            if let Ok(mut q) = self.inst.edits.queue.try_lock() {
                for (id, v) in q.drain(..) {
                    self.in_changes.push(id, v);
                }
            }
            // Played notes for this piece; the last piece also takes any
            // event that landed past the end.
            self.events.clear();
            // The controller map as last refreshed on the plugin thread.
            let cmap = self.inst.controllers.try_lock().ok().map(|g| *g);
            let end = if done + n >= frames { u32::MAX } else { (done + n) as u32 };
            while let Some(t) = events.get(next).filter(|t| t.offset < end) {
                let at = (t.offset as usize).saturating_sub(done).min(n - 1) as i32;
                match t.ev {
                    Ev::NoteOn { ch, pitch, .. } => {
                        let id = self.next_note;
                        self.next_note = if id >= i16::MAX - 1 { 1 } else { id + 1 };
                        if let Some(h) = self.held.iter_mut().find(|h| h.0 == ch && h.1 == pitch) {
                            h.2 = id;
                        } else {
                            self.held.push((ch, pitch, id));
                        }
                        if let Some(e) = note_event_with_id(t.ev, at, id) {
                            self.events.push(e);
                        }
                    }
                    Ev::NoteOff { ch, pitch, .. } => {
                        let id = match self.held.iter().position(|h| h.0 == ch && h.1 == pitch) {
                            Some(p) => self.held.remove(p).2,
                            None => -1,
                        };
                        if let Some(e) = note_event_with_id(t.ev, at, id) {
                            self.events.push(e);
                        }
                    }
                    _ => {
                        // VST3 has no controller events, so a rescue
                        // controller (All Sound Off / All Notes Off) cannot
                        // reach the plugin as a setting the way a knob move
                        // does: it lands as note-offs, with their own ids,
                        // for everything held on that channel.
                        if let Ev::Cc { ch, num: 120 | 123, .. } = t.ev {
                            let mut held: Vec<(u8, u8, i16)> = Vec::new();
                            self.held.retain(|h| {
                                if h.0 == ch {
                                    held.push(*h);
                                    false
                                } else {
                                    true
                                }
                            });
                            for (hch, pitch, id) in held {
                                if let Some(e) = note_event_with_id(Ev::NoteOff { ch: hch, pitch, vel: 64 }, at, id) {
                                    self.events.push(e);
                                }
                            }
                        } else if let Some((ctrl, v)) = t.ev.as_controller() {
                            if let Some(id) = cmap.and_then(|m| controller_param(&m, t.ev.channel(), ctrl)) {
                                self.in_changes.add(id, at, v);
                            }
                        }
                    }
                }
                next += 1;
            }
            self.out_changes.clear();
            self.out_events.clear();
            // Transport for this piece: the shared running clock (so a
            // rebuilt chain keeps a synced effect's place instead of
            // restarting it at zero), the live tempo, and 4/4. The playing
            // flag is set because sound really is being processed now, and
            // only the fields actually supplied are flagged valid.
            let tempo = crate::fx::tempo_bpm() as f64;
            self.ctx.tempo = tempo;
            self.ctx.timeSigNumerator = 4;
            self.ctx.timeSigDenominator = 4;
            let (samples, beats, bar) = transport_position(start_secs + done as f64 / rate, tempo, rate);
            self.ctx.projectTimeSamples = samples;
            self.ctx.continousTimeSamples = samples;
            self.ctx.projectTimeMusic = beats;
            self.ctx.barPositionMusic = bar;
            self.ctx.state = ProcessContext_::StatesAndFlags_::kPlaying as u32
                | ProcessContext_::StatesAndFlags_::kTempoValid as u32
                | ProcessContext_::StatesAndFlags_::kTimeSigValid as u32
                | ProcessContext_::StatesAndFlags_::kContTimeValid as u32
                | ProcessContext_::StatesAndFlags_::kProjectTimeMusicValid as u32
                | ProcessContext_::StatesAndFlags_::kBarPositionValid as u32;
            self.wire();
            let mut data = ProcessData {
                processMode: ProcessModes_::kRealtime as i32,
                symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
                numSamples: n as i32,
                numInputs: self.in_bus.len() as i32,
                numOutputs: self.out_bus.len() as i32,
                inputs: if self.in_bus.is_empty() { std::ptr::null_mut() } else { self.in_bus.as_mut_ptr() },
                outputs: self.out_bus.as_mut_ptr(),
                inputParameterChanges: self.in_changes.as_com_ref::<IParameterChanges>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut()),
                outputParameterChanges: self.out_changes.as_com_ref::<IParameterChanges>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut()),
                inputEvents: if self.events_in > 0 { self.events.as_com_ref::<IEventList>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut()) } else { std::ptr::null_mut() },
                outputEvents: self.out_events.as_com_ref::<IEventList>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut()),
                processContext: &mut self.ctx,
            };
            let res = unsafe { self.inst.processor.process(&mut data) };
            // Bad numbers from the plugin are as much a failure as an error
            // return: they must never reach the block (and every block
            // after it) unchecked.
            let finite = res == kResultOk && (0..out_main).all(|c| self.outs.get(c).is_some_and(|b| b[..n].iter().all(|x| x.is_finite())));
            let good = res == kResultOk && finite;
            if good {
                self.bad_blocks = 0;
            } else {
                self.bad_blocks += 1;
                if self.bad_blocks >= 3 && !self.failed {
                    self.failed = true;
                    self.inst.failed.store(true, Ordering::Relaxed);
                    crate::applog::warn("plugins", format!("{} keeps failing or giving bad numbers; its sound now passes dry (toggle the step off and on to try it again)", self.inst.name));
                }
            }
            if good && out_main > 0 {
                if ch == 1 {
                    for (f, x) in block.iter_mut().enumerate() {
                        let mut s = 0.0;
                        for c in 0..out_main {
                            s += self.outs[c][f];
                        }
                        *x = s / out_main as f32;
                    }
                } else {
                    for c in 0..ch {
                        let from = output_src(out_main, ch, c);
                        for f in 0..n {
                            block[f * ch + c] = from.and_then(|s| self.outs.get(s)).map_or(0.0, |b| b[f]);
                        }
                    }
                }
            }
            // Whatever the plugin produced for itself this block: read and
            // count it rather than throwing it away unseen.
            self.scratch_events.clear();
            self.out_events.drain_into(&mut self.scratch_events);
            self.out_events_seen = self.out_events_seen.saturating_add(self.scratch_events.len() as u32);
            self.scratch_params.clear();
            self.out_changes.drain_last(&mut self.scratch_params);
            self.out_params_seen = self.out_params_seen.saturating_add(self.scratch_params.len() as u32);
            // Mirror the counts onto the instance so the plugin list can
            // show them (the runner itself is the audio thread's alone).
            self.inst.out_events_seen.fetch_add(self.scratch_events.len() as u32, Ordering::Relaxed);
            self.inst.out_params_seen.fetch_add(self.scratch_params.len() as u32, Ordering::Relaxed);
            let dropped = self.in_changes.dropped() + self.out_changes.dropped();
            if dropped > self.dropped_seen {
                self.dropped_seen = dropped;
                if !self.dropped_warned {
                    self.dropped_warned = true;
                    crate::applog::warn("plugins", format!("{} dropped {} parameter change(s) because too many arrived at once", self.inst.name, dropped));
                }
            }
            done += n;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surround_channels_the_chain_lacks_stay_silent() {
        // A 6-channel bus in a stereo chain: L/R carry, the rest are silence,
        // never the right channel copied everywhere.
        assert_eq!(input_src(6, 2, 0), Some(0));
        assert_eq!(input_src(6, 2, 1), Some(1));
        assert_eq!(input_src(6, 2, 2), None);
        assert_eq!(input_src(6, 2, 5), None);
        // A mono block feeds every channel of the plugin.
        assert_eq!(input_src(2, 1, 1), Some(0));
        assert_eq!(input_src(6, 1, 4), Some(0));
        // A mono plugin in a stereo chain gets the left channel only.
        assert_eq!(input_src(1, 2, 0), Some(0));
    }

    #[test]
    fn chain_channels_the_plugin_lacks_stay_silent() {
        assert_eq!(output_src(2, 2, 1), Some(1));
        assert_eq!(output_src(2, 6, 5), None);
        assert_eq!(output_src(6, 6, 5), Some(5));
        assert_eq!(output_src(1, 2, 1), Some(0));
        assert_eq!(output_src(0, 2, 0), None);
    }

    #[test]
    fn controllers_map_by_number_with_channel_fallback() {
        let mut map = empty_controller_map();
        // Mod wheel (1) and pitch bend (129) mapped on channel 1 only;
        // volume (7) mapped on channel 4 only.
        map[0][1] = Some(10);
        map[0][129] = Some(11);
        map[3][7] = Some(12);
        assert_eq!(controller_param(&map, 5, 1), Some(10));
        assert_eq!(controller_param(&map, 5, 129), Some(11));
        assert_eq!(controller_param(&map, 3, 7), Some(12));
        assert_eq!(controller_param(&map, 0, 7), None);
        assert_eq!(controller_param(&map, 0, 64), None);
        assert_eq!(controller_param(&map, 0, 127), None);
        assert_eq!(controller_param(&map, 0, -1), None);
        assert_eq!(controller_param(&map, 0, 130), None);
        // Aftertouch (128) is a valid slot.
        map[0][128] = Some(13);
        assert_eq!(controller_param(&map, 9, 128), Some(13));
    }

    #[test]
    fn transport_position_counts_samples_beats_and_bar_place() {
        assert_eq!(transport_position(0.0, 120.0, 48_000.0), (0, 0.0, 0.0));
        // Two seconds at 120 bpm (2 beats a second) is one full 4/4 bar.
        assert_eq!(transport_position(2.0, 120.0, 48_000.0), (96_000, 4.0, 0.0));
        assert_eq!(transport_position(1.0, 120.0, 48_000.0), (48_000, 2.0, 2.0));
        assert_eq!(transport_position(0.5, 60.0, 44_100.0), (22_050, 0.5, 0.5));
        // Bad inputs fall back instead of handing a plugin nonsense.
        assert_eq!(transport_position(f64::NAN, 0.0, 0.0), (0, 0.0, 0.0));
    }
}
