//! One loaded VST2 plugin: the host callback it talks back to, the calls that
//! set it up, its saved settings, and the sound path (`Runner`).
//!
//! A plugin's library is never unloaded. Many plugins crash when their DLL goes
//! away while a thread or window of theirs is still alive.

use std::cell::{Cell, UnsafeCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH};

use super::abi::*;
use crate::miditrack::Timed;

/// The most frames handed to a plugin in one call.
pub const MAX_BLOCK: usize = 2048;

/// Sanity caps on sizes a plugin reports. A buggy or hostile DLL reporting
/// hundreds of millions of channels must be refused, not handed to the
/// allocator (allocation failure aborts the whole app).
pub const MAX_CHANNELS: i32 = 64;
pub const MAX_PARAMS: i32 = 8192;
/// The most bytes of saved settings (one chunk) we will copy or accept.
pub const MAX_CHUNK_BYTES: usize = 32 * 1024 * 1024;

/// FNV-1a (64-bit): a plain deterministic hash. Unlike `DefaultHasher` it
/// gives the same answer on every thread and in every run, which saved-state
/// identity needs (chain sync and editor close run on different threads).
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Refuse a plugin whose reported shape cannot be served safely.
pub fn validate_layout(inputs: i32, outputs: i32, params: i32) -> Result<(), String> {
    if !(0..=MAX_CHANNELS).contains(&inputs) {
        return Err(format!("plugin reports {inputs} inputs, which is not sane (0 to {MAX_CHANNELS})"));
    }
    if outputs < 1 {
        return Err("plugin has no sound output".into());
    }
    if outputs > MAX_CHANNELS {
        return Err(format!("plugin reports {outputs} outputs, which is not sane (1 to {MAX_CHANNELS})"));
    }
    if !(0..=MAX_PARAMS).contains(&params) {
        return Err(format!("plugin reports {params} parameters, which is not sane (0 to {MAX_PARAMS})"));
    }
    Ok(())
}

/// Which sound entry point a plugin actually provides. The replacing pointer
/// is preferred when present, whatever the flags claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProcKind {
    Replacing,
    Accumulating,
    DoubleOnly,
    None,
}

fn proc_kind(has_replacing: bool, has_process: bool, has_double: bool) -> ProcKind {
    if has_replacing {
        ProcKind::Replacing
    } else if has_process {
        ProcKind::Accumulating
    } else if has_double {
        ProcKind::DoubleOnly
    } else {
        ProcKind::None
    }
}

/// What a plugin asks the host about itself and the song position.
pub struct HostCtx {
    pub rate: f64,
    time: Mutex<VstTimeInfo>,
    /// A copy handed to the plugin by `audioMasterGetTime`, refreshed under
    /// the lock on each query: plugins copy the fields straight away, and
    /// this keeps their reads off the audio thread's writes.
    time_view: UnsafeCell<VstTimeInfo>,
    /// The plugin's own window, when open, so it can ask for a new size.
    pub editor: AtomicIsize,
    /// Set when the plugin says its input/output counts changed
    /// (`audioMasterIOChanged`); the runner spots it and rebuilds its buffers.
    pub io_dirty: AtomicBool,
}

unsafe impl Send for HostCtx {}
unsafe impl Sync for HostCtx {}

fn lock_time(m: &Mutex<VstTimeInfo>) -> std::sync::MutexGuard<'_, VstTimeInfo> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn tempo() -> f64 {
    crate::fx::tempo_bpm() as f64
}

impl HostCtx {
    fn new(rate: f64) -> Self {
        let t = VstTimeInfo {
            samplePos: 0.0,
            sampleRate: rate,
            nanoSeconds: 0.0,
            ppqPos: 0.0,
            tempo: tempo(),
            barStartPos: 0.0,
            cycleStartPos: 0.0,
            cycleEndPos: 0.0,
            timeSigNumerator: 4,
            timeSigDenominator: 4,
            smpteOffset: 0,
            smpteFrameRate: 0,
            samplesToNextClock: 0,
            flags: kVstTransportPlaying | kVstPpqPosValid | kVstTempoValid | kVstBarsValid | kVstTimeSigValid,
        };
        Self { rate, time: Mutex::new(t), time_view: UnsafeCell::new(t), editor: AtomicIsize::new(0), io_dirty: AtomicBool::new(false) }
    }

    /// Move the song position on by `frames` (audio thread).
    fn advance(&self, pos: u64) {
        let secs = pos as f64 / self.rate;
        let ppq = secs * tempo() / 60.0;
        let mut t = lock_time(&self.time);
        t.tempo = tempo();
        t.samplePos = pos as f64;
        t.nanoSeconds = secs * 1e9;
        t.ppqPos = ppq;
        t.barStartPos = (ppq / 4.0).floor() * 4.0;
    }

    pub fn time_info(&self) -> VstTimeInfo {
        *lock_time(&self.time)
    }

    /// The stable address `audioMasterGetTime` hands out: a copy refreshed
    /// under the lock, so the plugin's own reads never race `advance`.
    fn time_ptr(&self) -> *const VstTimeInfo {
        let snapshot = *lock_time(&self.time);
        unsafe {
            *self.time_view.get() = snapshot;
            self.time_view.get()
        }
    }
}

/// Every live context, so a pointer a plugin hands back is never trusted blindly.
static CTXS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

thread_local! {
    /// The context of the plugin being created on this thread: plugins call the
    /// host before they have returned their AEffect.
    static LOADING: Cell<usize> = const { Cell::new(0) };
}

fn ctxs_lock() -> std::sync::MutexGuard<'static, Vec<usize>> {
    CTXS.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe fn ctx_for<'a>(effect: *mut AEffect) -> Option<&'a HostCtx> {
    // Check the signature before trusting the pointer at all: a garbage
    // `effect` must read as "no context", not crash the host.
    if !effect.is_null() && (*effect).magic == MAGIC {
        let u = (*effect).user as usize;
        if u != 0 && ctxs_lock().contains(&u) {
            return Some(&*(u as *const HostCtx));
        }
    }
    let l = LOADING.with(|c| c.get());
    (l != 0).then(|| &*(l as *const HostCtx))
}

unsafe fn put_str(ptr: *mut c_void, s: &str, max: usize) {
    if ptr.is_null() || max == 0 {
        return;
    }
    let n = s.len().min(max - 1);
    std::ptr::copy_nonoverlapping(s.as_ptr(), ptr as *mut u8, n);
    *(ptr as *mut u8).add(n) = 0;
}

/// Read a plugin-supplied C string, scanning at most 256 bytes for the NUL so
/// an unterminated string cannot run away through plugin memory.
unsafe fn get_str(ptr: *const c_void) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let base = ptr as *const u8;
    let mut bytes: Vec<u8> = Vec::new();
    for i in 0..256usize {
        let b = *base.add(i);
        if b == 0 {
            break;
        }
        bytes.push(b);
    }
    String::from_utf8_lossy(&bytes).to_string()
}

/// Answers a plugin's questions. Anything not listed gets 0, "not supported".
#[allow(non_upper_case_globals)]
pub unsafe extern "C" fn host_callback(effect: *mut AEffect, opcode: i32, index: i32, value: isize, ptr: *mut c_void, _opt: f32) -> isize {
    let ctx = ctx_for(effect);
    let rate = ctx.map(|c| c.rate).unwrap_or(48_000.0);
    match opcode {
        audioMasterVersion => 2400,
        audioMasterCurrentId => 0,
        audioMasterGetTime => ctx.map(|c| c.time_ptr() as isize).unwrap_or(0),
        audioMasterGetSampleRate => rate as isize,
        audioMasterGetBlockSize => MAX_BLOCK as isize,
        audioMasterGetInputLatency | audioMasterGetOutputLatency => 0,
        audioMasterGetLanguage => 1,
        audioMasterGetVendorString => {
            put_str(ptr, "Etcher", 64);
            1
        }
        audioMasterGetProductString => {
            put_str(ptr, "Etcher Audio Router", 64);
            1
        }
        audioMasterGetVendorVersion => 1000,
        audioMasterCanDo => match get_str(ptr).as_str() {
            // Not "supplyIdle": we only tick a plugin while its window is
            // open, and claiming more would leave plugins waiting forever
            // for idle callbacks that never come.
            "sizeWindow" | "sendVstTimeInfo" | "startStopProcess" => 1,
            _ => 0,
        },
        audioMasterIOChanged => {
            if let Some(c) = ctx {
                c.io_dirty.store(true, Ordering::Relaxed);
            }
            1
        }
        audioMasterSizeWindow => {
            let hwnd = ctx.map(|c| c.editor.load(Ordering::Relaxed)).unwrap_or(0);
            if hwnd != 0 {
                super::editor::resize_to(hwnd, index, value as i32);
                1
            } else {
                0
            }
        }
        // Idle, UpdateDisplay, Automate, BeginEdit, EndEdit, events: nothing
        // to do in a headless chain.
        _ => 0,
    }
}

/// The plugin as it was found: what the scan and the lists show.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub uid: i32,
    pub name: String,
    pub vendor: String,
    pub version: i32,
    pub inputs: i32,
    pub outputs: i32,
    pub params: i32,
    pub programs: i32,
    pub synth: bool,
    pub chunks: bool,
    pub editor: bool,
    pub shell: bool,
    pub delay: i32,
}

pub struct Instance {
    eff: *mut AEffect,
    ctx: Box<HostCtx>,
    pub path: PathBuf,
    pub name: String,
    pub facts: Facts,
    pub latency: AtomicU32,
    /// Its own window is open.
    pub window: std::sync::atomic::AtomicBool,
    /// Held while the plugin runs, saves or loads settings: plugins do not
    /// expect those at the same moment.
    lock: Mutex<()>,
    /// Why the saved settings could not be applied at load, if they could
    /// not. The plugin still runs on its defaults; this is shown to the owner
    /// instead of refusing the plugin outright.
    pub state_warning: String,
    /// Whether effStartProcess was sent, so a load refused during
    /// validation is closed without a stop it never started from.
    started: bool,
}

unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect()
}

impl Instance {
    /// Load, open and switch on a plugin. Plugin thread only.
    pub fn load(path: &Path, rate: f64) -> Result<Instance, String> {
        Self::load_with_state(path, rate, None)
    }

    /// Load a plugin and land `state` (its saved settings) before it starts
    /// processing: open, set rate/block, apply the chunk, then mains on and
    /// start. A state that will not apply does not refuse the plugin: it
    /// runs on its defaults and `state_warning` says why. Plugin thread only.
    pub fn load_with_state(path: &Path, rate: f64, state: Option<&[u8]>) -> Result<Instance, String> {
        unsafe {
            let w = wide(path);
            // Let the plugin find DLLs that sit beside it.
            let h = LoadLibraryExW(PCWSTR(w.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH)
                .map_err(|e| format!("cannot load {}: {e}", path.display()))?;
            let main = GetProcAddress(h, PCSTR(b"VSTPluginMain\0".as_ptr())).or_else(|| GetProcAddress(h, PCSTR(b"main\0".as_ptr())));
            let main: PluginMain = std::mem::transmute(main.ok_or_else(|| format!("{} is not a VST2 plugin (no VSTPluginMain)", path.display()))?);
            let ctx = Box::new(HostCtx::new(rate));
            let key = &*ctx as *const HostCtx as usize;
            ctxs_lock().push(key);
            LOADING.with(|c| c.set(key));
            // A panic unwinding out of the plugin's entry point (through our
            // own callback) reads as "made no plugin" rather than aborting.
            // A native crash cannot be caught in-process; the scanner's
            // child probe is what contains those.
            let eff = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| main(host_callback))).unwrap_or(std::ptr::null_mut());
            LOADING.with(|c| c.set(0));
            let fail = |m: String| {
                ctxs_lock().retain(|k| *k != key);
                Err(m)
            };
            if eff.is_null() {
                return fail(format!("{} did not make a plugin", path.display()));
            }
            if (*eff).magic != MAGIC {
                return fail(format!("{} is not a VST2 plugin (wrong signature)", path.display()));
            }
            (*eff).user = key as *mut c_void;
            let mut inst = Instance {
                eff,
                ctx,
                path: path.to_path_buf(),
                name: String::new(),
                facts: Facts::default(),
                latency: AtomicU32::new(0),
                window: std::sync::atomic::AtomicBool::new(false),
                lock: Mutex::new(()),
                state_warning: String::new(),
                started: false,
            };
            let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| path.display().to_string());
            // So load-time errors name the plugin before its real name is read.
            inst.name = stem.clone();
            inst.dispatch(effOpen, 0, 0, std::ptr::null_mut(), 0.0);
            inst.dispatch(effSetSampleRate, 0, 0, std::ptr::null_mut(), rate as f32);
            inst.dispatch(effSetBlockSize, 0, MAX_BLOCK as isize, std::ptr::null_mut(), 0.0);

            // Validate the shape before the plugin processes anything, so a
            // broken plugin is a load error, not silence or a wild allocation.
            if (*eff).dispatcher.is_none() {
                return Err(format!("{stem} cannot be set up (it has no dispatcher)"));
            }
            match proc_kind((*eff).processReplacing.is_some(), (*eff).process.is_some(), (*eff).processDoubleReplacing.is_some()) {
                ProcKind::DoubleOnly => return Err(format!("{stem} only does double-precision processing, which is not supported")),
                ProcKind::None => return Err(format!("{stem} has no sound processing entry point")),
                _ => {}
            }
            if let Err(m) = validate_layout((*eff).numInputs, (*eff).numOutputs, (*eff).numParams) {
                return Err(format!("{stem}: {m}"));
            }
            if inst.dispatch(effGetPlugCategory, 0, 0, std::ptr::null_mut(), 0.0) == kPlugCategShell {
                return Err(format!("{stem} is a shell plugin, which holds several plugins and is not supported"));
            }
            let ratio = (*eff).ioRatio;
            if ratio.is_finite() && ratio != 0.0 && (ratio - 1.0).abs() > 0.01 {
                crate::applog::warn("plugins", format!("{stem} reports a sample-count ratio of {ratio}; running it as 1:1"));
            }
            // `set_state` asks whether this plugin takes chunks; say so
            // before the full facts are read below.
            inst.facts.chunks = (*eff).flags & effFlagsProgramChunks != 0;
            if let Some(bytes) = state {
                if !bytes.is_empty() {
                    if let Err(e) = inst.set_state(bytes) {
                        inst.state_warning = e;
                    }
                }
            }
            inst.dispatch(effMainsChanged, 0, 1, std::ptr::null_mut(), 0.0);
            inst.dispatch(effStartProcess, 0, 0, std::ptr::null_mut(), 0.0);
            inst.started = true;

            let e = &*eff;
            let name = inst.text(effGetEffectName, 64);
            let product = inst.text(effGetProductString, 64);
            inst.name = [name, product, stem.clone()].into_iter().find(|s| !s.trim().is_empty()).unwrap_or_default();
            inst.facts = Facts {
                uid: e.uniqueID,
                name: inst.name.clone(),
                vendor: inst.text(effGetVendorString, 64),
                version: e.version,
                inputs: e.numInputs,
                outputs: e.numOutputs,
                params: e.numParams,
                programs: e.numPrograms,
                synth: e.flags & effFlagsIsSynth != 0,
                chunks: e.flags & effFlagsProgramChunks != 0,
                editor: e.flags & effFlagsHasEditor != 0,
                shell: inst.dispatch(effGetPlugCategory, 0, 0, std::ptr::null_mut(), 0.0) == kPlugCategShell,
                delay: e.initialDelay,
            };
            inst.latency.store(e.initialDelay.max(0) as u32, Ordering::Relaxed);
            Ok(inst)
        }
    }

    /// One call into the plugin. A panic unwinding out of it (through our
    /// callback) reads as 0 rather than aborting the app; a native crash
    /// still cannot be caught in-process, which is what the scan probe and
    /// the size caps guard against.
    pub fn dispatch(&self, op: i32, index: i32, value: isize, ptr: *mut c_void, opt: f32) -> isize {
        unsafe {
            match (*self.eff).dispatcher {
                Some(d) => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| d(self.eff, op, index, value, ptr, opt))).unwrap_or(0),
                None => 0,
            }
        }
    }

    /// The input/output counts the plugin reports now, clamped to what we
    /// can serve. Plugins change these from their own window.
    pub fn counts(&self) -> (usize, usize) {
        unsafe {
            let e = &*self.eff;
            (e.numInputs.clamp(0, MAX_CHANNELS) as usize, e.numOutputs.clamp(1, MAX_CHANNELS) as usize)
        }
    }

    fn text(&self, op: i32, cap: usize) -> String {
        // The format promises at most 64 characters; give plugins more room.
        let mut buf = vec![0u8; cap.max(256)];
        self.dispatch(op, 0, 0, buf.as_mut_ptr() as *mut c_void, 0.0);
        let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).trim().to_string()
    }

    pub fn has_editor(&self) -> bool {
        self.facts.editor
    }

    pub fn param_count(&self) -> i32 {
        self.facts.params
    }

    pub fn host(&self) -> &HostCtx {
        &self.ctx
    }

    /// The delay the plugin reports now, in samples.
    pub fn refresh_latency(&self) -> u32 {
        let d = unsafe { (*self.eff).initialDelay }.max(0) as u32;
        self.latency.store(d, Ordering::Relaxed);
        d
    }

    // ------------------------------------------------------------ saved settings

    /// The plugin's settings. Plugins that keep a chunk give that (stamped
    /// with the chunk index it came from); the rest give every parameter
    /// value and the current program (marked `EPRM`). A chunk plugin that
    /// gives no chunk falls back to its parameters.
    pub fn state(&self) -> Result<Vec<u8>, String> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            if self.facts.chunks {
                // Ableton keeps the program chunk (index 1); fall back to the bank.
                // The length is capped before anything is copied out of
                // plugin memory.
                for index in [1, 0] {
                    let mut p: *mut u8 = std::ptr::null_mut();
                    let n = self.dispatch(effGetChunk, index, 0, &mut p as *mut *mut u8 as *mut c_void, 0.0);
                    if n > 0 && (n as usize) <= MAX_CHUNK_BYTES && !p.is_null() {
                        let payload = std::slice::from_raw_parts(p, n as usize).to_vec();
                        return Ok(stamp_chunk(index, &payload));
                    }
                }
            }
            let e = &*self.eff;
            let get = e.getParameter.ok_or_else(|| format!("{} cannot report its settings", self.name))?;
            let count = e.numParams;
            if !(0..=MAX_PARAMS).contains(&count) {
                return Err(format!("{} reports {count} parameters, which is not sane", self.name));
            }
            let program = self.dispatch(effGetProgram, 0, 0, std::ptr::null_mut(), 0.0) as i32;
            let eff = self.eff;
            let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut out = PARAMS_MAGIC.to_vec();
                out.extend(program.to_le_bytes());
                out.extend((count as u32).to_le_bytes());
                for i in 0..count {
                    out.extend(get(eff, i).to_le_bytes());
                }
                out
            }));
            match built {
                Ok(v) => Ok(v),
                Err(_) => Err(format!("{} crashed while saving its settings", self.name)),
            }
        }
    }

    pub fn set_state(&self, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        if bytes.len() > MAX_CHUNK_BYTES + 16 {
            return Err(format!("saved settings for {} are too large ({} bytes)", self.name, bytes.len()));
        }
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            if let Some((index, payload)) = parse_chunk_header(bytes) {
                let r = self.dispatch(effSetChunk, index, payload.len() as isize, payload.as_ptr() as *mut c_void, 0.0);
                // Only a negative answer counts as a refusal: plenty of
                // plugins return 0 unconditionally, chunk accepted or not.
                if r < 0 {
                    return Err(format!("{} refused its saved settings", self.name));
                }
                return Ok(());
            }
            if bytes.len() >= 4 && &bytes[..4] == PARAMS_MAGIC {
                let (program, values) = read_params(bytes).ok_or_else(|| format!("saved settings do not fit {}", self.name))?;
                if let Some(p) = program {
                    // A saved program outside what the plugin now reports
                    // is ignored rather than handed to a dispatcher that
                    // may index by it.
                    let nprog = (*self.eff).numPrograms;
                    if p >= 0 && (nprog <= 0 || p < nprog) {
                        self.dispatch(effSetProgram, 0, p as isize, std::ptr::null_mut(), 0.0);
                    }
                }
                let e = &*self.eff;
                let set = e.setParameter.ok_or_else(|| format!("{} cannot take settings", self.name))?;
                let n = (e.numParams.clamp(0, MAX_PARAMS) as usize).min(values.len());
                let eff = self.eff;
                let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    for i in 0..n {
                        set(eff, i as i32, values[i]);
                    }
                }));
                return match done {
                    Ok(()) => Ok(()),
                    Err(_) => Err(format!("{} crashed while taking its settings", self.name)),
                };
            }
            if self.facts.chunks {
                // Settings saved before chunks were stamped with their index:
                // a program chunk (index 1), as they were always saved.
                let r = self.dispatch(effSetChunk, 1, bytes.len() as isize, bytes.as_ptr() as *mut c_void, 0.0);
                if r < 0 {
                    return Err(format!("{} refused its saved settings", self.name));
                }
                return Ok(());
            }
            Err(format!("saved settings do not fit {}", self.name))
        }
    }
}

const PARAMS_MAGIC: &[u8; 4] = b"EPRM";
/// Stamped in front of a chunk we saved, with the chunk index (0 bank,
/// 1 program) it must go back to: `EVC1` + one index byte + the chunk.
/// Settings saved before stamping have no header and load as program chunks.
const CHUNK_MAGIC: &[u8; 4] = b"EVC1";

fn stamp_chunk(index: i32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 5);
    out.extend(CHUNK_MAGIC);
    out.push(index.max(0) as u8);
    out.extend(payload);
    out
}

fn parse_chunk_header(b: &[u8]) -> Option<(i32, &[u8])> {
    if b.len() >= 5 && &b[..4] == CHUNK_MAGIC && b[4] <= 1 {
        Some((b[4] as i32, &b[5..]))
    } else {
        None
    }
}

/// The values of an `EPRM` blob, and its program number when the blob has
/// one. New blobs carry the program (`EPRM` + program + count + values);
/// blobs saved earlier are `EPRM` + count + values and read with no program.
pub fn read_params(b: &[u8]) -> Option<(Option<i32>, Vec<f32>)> {
    if b.len() < 8 || &b[..4] != PARAMS_MAGIC {
        return None;
    }
    let values = |body: &[u8]| body.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect::<Vec<f32>>();
    if b.len() >= 12 {
        let program = i32::from_le_bytes(b[4..8].try_into().ok()?);
        let n = u32::from_le_bytes(b[8..12].try_into().ok()?) as usize;
        if n <= MAX_PARAMS as usize && b.len() == 12 + n * 4 {
            return Some((Some(program), values(&b[12..])));
        }
    }
    let n = u32::from_le_bytes(b[4..8].try_into().ok()?) as usize;
    if n > MAX_PARAMS as usize || b.len() != 8 + n * 4 {
        return None;
    }
    Some((None, values(&b[8..])))
}

impl Drop for Instance {
    fn drop(&mut self) {
        // A window holds its own Arc, so none is open by the time we get here.
        if self.started {
            self.dispatch(effStopProcess, 0, 0, std::ptr::null_mut(), 0.0);
            self.dispatch(effMainsChanged, 0, 0, std::ptr::null_mut(), 0.0);
        }
        self.dispatch(effClose, 0, 0, std::ptr::null_mut(), 0.0);
        let key = &*self.ctx as *const HostCtx as usize;
        ctxs_lock().retain(|k| *k != key);
    }
}

// ---------------------------------------------------------------- sound

/// The audio side of one plugin: plain buffers, no allocation while running.
pub struct Runner {
    inst: Arc<Instance>,
    ins: Vec<Vec<f32>>,
    outs: Vec<Vec<f32>>,
    in_ptrs: Vec<*mut f32>,
    out_ptrs: Vec<*mut f32>,
    pos: u64,
    /// The plugin asked for channel counts we cannot serve: sound passes
    /// dry instead of handing it arrays it would overrun.
    io_broken: bool,
    /// Room for one block's MIDI, made once so playing allocates nothing.
    midi: Vec<VstMidiEvent>,
    sent: Box<VstEvents>,
}

unsafe impl Send for Runner {}

/// Put the events that land in one piece of a buffer into `out`, as the plugin
/// wants them: `done` frames of the buffer are already played, this piece has
/// `frames`, and `last` says no piece follows (so an event past the end plays
/// at the end instead of being lost). Starts at `events[from]` and returns how
/// many went into `out` and where the next piece starts. An event that does
/// not fit in `out` is dropped.
pub fn pack_events(events: &[Timed], from: usize, done: usize, frames: usize, last: bool, out: &mut [VstMidiEvent]) -> (usize, usize) {
    let end = if last { u32::MAX } else { (done + frames) as u32 };
    let (mut put, mut next) = (0, from);
    while let Some(t) = events.get(next).filter(|t| t.offset < end) {
        if let Some(slot) = out.get_mut(put) {
            let at = (t.offset as usize).saturating_sub(done).min(frames.saturating_sub(1));
            let [s, a, b] = t.ev.bytes();
            *slot = VstMidiEvent {
                kind: kVstMidiType,
                byteSize: std::mem::size_of::<VstMidiEvent>() as i32,
                deltaFrames: at as i32,
                flags: kVstMidiEventIsRealtime,
                midiData: [s, a, b, 0],
                ..Default::default()
            };
            put += 1;
        }
        next += 1;
    }
    (put, next)
}

impl Runner {
    pub fn new(inst: Arc<Instance>) -> Self {
        // Live counts, clamped: a plugin may have changed them in its own
        // window before this runner existed. Counts outside what we can
        // serve leave the runner dry-passing (see `io_broken`).
        let (raw_in, raw_out) = unsafe { ((*inst.eff).numInputs, (*inst.eff).numOutputs) };
        let io_broken = !(0..=MAX_CHANNELS).contains(&raw_in) || !(1..=MAX_CHANNELS).contains(&raw_out);
        let (n_in, n_out) = inst.counts();
        let mut ins: Vec<Vec<f32>> = (0..n_in).map(|_| vec![0.0; MAX_BLOCK]).collect();
        let mut outs: Vec<Vec<f32>> = (0..n_out).map(|_| vec![0.0; MAX_BLOCK]).collect();
        let in_ptrs = ins.iter_mut().map(|v| v.as_mut_ptr()).collect();
        let out_ptrs = outs.iter_mut().map(|v| v.as_mut_ptr()).collect();
        let mut midi = vec![VstMidiEvent::default(); MAX_VST_EVENTS];
        let mut sent = Box::new(VstEvents { numEvents: 0, reserved: 0, events: [std::ptr::null_mut(); MAX_VST_EVENTS] });
        for (p, e) in sent.events.iter_mut().zip(midi.iter_mut()) {
            *p = e;
        }
        Self { inst, ins, outs, in_ptrs, out_ptrs, pos: 0, io_broken, midi, sent }
    }

    /// Rebuild the buffers if the plugin said its channel counts changed
    /// (`audioMasterIOChanged`, usually from its own window). Runs before
    /// the plugin is called, so it never reads stale array lengths; the
    /// song position is kept. Allocates, but only on an IO change, which
    /// is rare.
    fn rebuild_if_io_changed(&mut self) {
        if !self.inst.ctx.io_dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let (raw_in, raw_out) = unsafe { ((*self.inst.eff).numInputs, (*self.inst.eff).numOutputs) };
        if !(0..=MAX_CHANNELS).contains(&raw_in) || !(1..=MAX_CHANNELS).contains(&raw_out) {
            self.io_broken = true;
            crate::applog::warn("plugins", format!("{} reported channel counts we cannot serve ({raw_in} in, {raw_out} out); leaving its sound dry", self.inst.name));
            return;
        }
        let (n_in, n_out) = (raw_in as usize, raw_out as usize);
        if n_in == self.ins.len() && n_out == self.outs.len() {
            return;
        }
        self.ins = (0..n_in).map(|_| vec![0.0; MAX_BLOCK]).collect();
        self.outs = (0..n_out).map(|_| vec![0.0; MAX_BLOCK]).collect();
        self.in_ptrs = self.ins.iter_mut().map(|v| v.as_mut_ptr()).collect();
        self.out_ptrs = self.outs.iter_mut().map(|v| v.as_mut_ptr()).collect();
    }

    /// Ready the output buffers for one call. Replacing plugins overwrite
    /// theirs, so zeros are just a safety net. Old accumulating `process`
    /// plugins work on the outputs in place and expect the input sitting
    /// there, so seed each output from its matching input instead of
    /// zeroing (zeroing silences them); outputs past the inputs repeat the
    /// last input.
    fn prepare_outs(&mut self, frames: usize, legacy: bool) {
        let n_in = self.ins.len();
        if legacy && n_in > 0 {
            for j in 0..self.outs.len() {
                let s = j.min(n_in - 1);
                unsafe { std::ptr::copy_nonoverlapping(self.in_ptrs[s], self.out_ptrs[j], frames) };
            }
        } else {
            for o in self.outs.iter_mut() {
                o[..frames].fill(0.0);
            }
        }
    }

    /// One guarded call into the plugin's sound entry point.
    fn call_proc(&mut self, f: Option<Process>, frames: usize) {
        let Some(f) = f else { return };
        let eff = self.inst.eff;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            f(eff, self.in_ptrs.as_mut_ptr(), self.out_ptrs.as_mut_ptr(), frames as i32)
        }));
    }

    /// Run the plugin over `buf` (interleaved, `ch` channels) in place. A
    /// mono-in/mono-out plugin on a wider track runs once per channel
    /// (dual-mono) so the sides stay separate; other mismatches mix down or
    /// duplicate as before. While settings are being saved or loaded the
    /// sound passes through untouched.
    pub fn process(&mut self, buf: &mut [f32], ch: usize) {
        self.process_events(buf, ch, &[]);
    }

    /// `process` with played notes: `events` are in time order and `offset` is
    /// in frames from the start of `buf`. Each reaches the plugin just before
    /// the piece it lands in, with its place in that piece.
    pub fn process_events(&mut self, buf: &mut [f32], ch: usize, events: &[Timed]) {
        let ch = ch.max(1);
        // Guard held through a clone of the instance Arc, so the lock
        // borrow does not tie up `self` while the calls below need it
        // mutably.
        let inst = Arc::clone(&self.inst);
        let Ok(_g) = inst.lock.try_lock() else { return };
        self.rebuild_if_io_changed();
        if self.io_broken {
            return;
        }
        let (n_in, n_out) = (self.ins.len(), self.outs.len());
        let eff = self.inst.eff;
        // Prefer the replacing entry point when it exists, whatever the
        // flags claim; the accumulating one is the legacy fallback.
        let (proc_fn, legacy) = unsafe {
            let r = (*eff).processReplacing;
            let l = (*eff).process;
            (r.or(l), r.is_none() && l.is_some())
        };
        if proc_fn.is_none() {
            return;
        }
        let total = buf.len() / ch;
        let (mut done, mut next) = (0usize, 0usize);
        for block in buf.chunks_mut(MAX_BLOCK * ch) {
            let frames = block.len() / ch;
            if frames == 0 {
                break;
            }
            let (put, after) = pack_events(events, next, done, frames, done + frames >= total, &mut self.midi);
            next = after;
            done += frames;
            if put > 0 {
                self.sent.numEvents = put as i32;
                let p = &mut *self.sent as *mut VstEvents as *mut c_void;
                self.inst.dispatch(effProcessEvents, 0, 0, p, 0.0);
            }
            if n_in == 1 && n_out == 1 && ch > 1 {
                // Dual-mono: run the plugin once per channel on that
                // channel alone, so L/R separation survives a mono plugin
                // instead of being mixed down. Each channel is read into
                // the input buffer before its own result is written back
                // over the same channel, so later channels still see
                // their untouched input.
                for c in 0..ch {
                    for (f, d) in self.ins[0][..frames].iter_mut().enumerate() {
                        *d = block[f * ch + c];
                    }
                    self.prepare_outs(frames, legacy);
                    self.inst.ctx.advance(self.pos);
                    self.call_proc(proc_fn, frames);
                    for f in 0..frames {
                        block[f * ch + c] = self.outs[0][f];
                    }
                }
            } else {
                for (j, dst) in self.ins.iter_mut().enumerate() {
                    let dst = &mut dst[..frames];
                    if n_in == 1 {
                        let k = 1.0 / ch as f32;
                        for (f, d) in dst.iter_mut().enumerate() {
                            *d = block[f * ch..f * ch + ch].iter().sum::<f32>() * k;
                        }
                    } else if j < ch || ch == 1 {
                        let c = if ch == 1 { 0 } else { j };
                        for (f, d) in dst.iter_mut().enumerate() {
                            *d = block[f * ch + c];
                        }
                    } else {
                        dst.fill(0.0);
                    }
                }
                self.prepare_outs(frames, legacy);
                self.inst.ctx.advance(self.pos);
                self.call_proc(proc_fn, frames);
                for c in 0..ch {
                    let src = &self.outs[if n_out == 1 { 0 } else { c.min(n_out - 1) }];
                    for f in 0..frames {
                        block[f * ch + c] = src[f];
                    }
                }
            }
            self.pos += frames as u64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_blob_round_trips() {
        // Blobs saved before the program number was kept: no program.
        let mut b = PARAMS_MAGIC.to_vec();
        b.extend(3u32.to_le_bytes());
        for v in [0.0f32, 0.5, 1.0] {
            b.extend(v.to_le_bytes());
        }
        assert_eq!(read_params(&b), Some((None, vec![0.0, 0.5, 1.0])));
        assert_eq!(read_params(&b[..b.len() - 1]), None);
        assert_eq!(read_params(b"nope"), None);
        // New blobs carry the program number in front of the values.
        let mut n = PARAMS_MAGIC.to_vec();
        n.extend(7i32.to_le_bytes());
        n.extend(3u32.to_le_bytes());
        for v in [0.0f32, 0.5, 1.0] {
            n.extend(v.to_le_bytes());
        }
        assert_eq!(read_params(&n), Some((Some(7), vec![0.0, 0.5, 1.0])));
        assert_eq!(read_params(&n[..n.len() - 1]), None);
    }

    #[test]
    fn fnv_hash_is_stable_and_known() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a(b"same state"), fnv1a(b"same state"));
        assert_ne!(fnv1a(b"same state"), fnv1a(b"other state"));
    }

    #[test]
    fn layout_validation_rejects_absurd_counts() {
        assert!(validate_layout(0, 2, 10).is_ok());
        assert!(validate_layout(2, 2, 0).is_ok());
        assert!(validate_layout(-1, 2, 0).is_err());
        assert!(validate_layout(2, 0, 0).is_err());
        assert!(validate_layout(500_000_000, 2, 0).is_err());
        assert!(validate_layout(2, 65, 0).is_err());
        assert!(validate_layout(2, 2, 8193).is_err());
        assert!(validate_layout(2, 2, -1).is_err());
    }

    #[test]
    fn process_kind_prefers_replacing_then_legacy() {
        assert_eq!(proc_kind(true, true, true), ProcKind::Replacing);
        assert_eq!(proc_kind(false, true, true), ProcKind::Accumulating);
        assert_eq!(proc_kind(false, false, true), ProcKind::DoubleOnly);
        assert_eq!(proc_kind(false, false, false), ProcKind::None);
    }

    #[test]
    fn chunk_stamp_keeps_its_index() {
        assert_eq!(parse_chunk_header(&stamp_chunk(0, b"bank")), Some((0, &b"bank"[..])));
        assert_eq!(parse_chunk_header(&stamp_chunk(1, b"prog")), Some((1, &b"prog"[..])));
        // Settings saved before stamping have no header.
        assert_eq!(parse_chunk_header(b"raw chunk"), None);
        let mut bad = stamp_chunk(1, b"x");
        bad[4] = 9;
        assert_eq!(parse_chunk_header(&bad), None);
    }

    #[test]
    fn host_answers_the_basic_questions() {
        unsafe {
            let eff: *mut AEffect = std::ptr::null_mut();
            let none: *mut c_void = std::ptr::null_mut();
            assert_eq!(host_callback(eff, audioMasterVersion, 0, 0, none, 0.0), 2400);
            assert_eq!(host_callback(eff, audioMasterGetSampleRate, 0, 0, none, 0.0), 48_000);
            assert_eq!(host_callback(eff, audioMasterGetBlockSize, 0, 0, none, 0.0), MAX_BLOCK as isize);
            let mut buf = [0u8; 64];
            assert_eq!(host_callback(eff, audioMasterGetVendorString, 0, 0, buf.as_mut_ptr() as *mut c_void, 0.0), 1);
            assert_eq!(&buf[..6], b"Etcher");
            assert_eq!(buf[6], 0);
            let ask = std::ffi::CString::new("sendVstTimeInfo").unwrap();
            assert_eq!(host_callback(eff, audioMasterCanDo, 0, 0, ask.as_ptr() as *mut c_void, 0.0), 1);
            // Idle is only ticked while a window is open, so it is not claimed.
            let idle = std::ffi::CString::new("supplyIdle").unwrap();
            assert_eq!(host_callback(eff, audioMasterCanDo, 0, 0, idle.as_ptr() as *mut c_void, 0.0), 0);
            let no = std::ffi::CString::new("openFileSelector").unwrap();
            assert_eq!(host_callback(eff, audioMasterCanDo, 0, 0, no.as_ptr() as *mut c_void, 0.0), 0);
        }
    }

    fn timed(offset: u32, ev: crate::miditrack::Ev) -> Timed {
        Timed { offset, ev }
    }

    #[test]
    fn events_are_packed_with_their_place_in_the_piece() {
        use crate::miditrack::Ev;
        let on = Ev::NoteOn { ch: 2, pitch: 60, vel: 100 };
        let off = Ev::NoteOff { ch: 2, pitch: 60, vel: 0 };
        let evs = [timed(10, on), timed(3000, off), timed(5000, Ev::Bend { ch: 2, val: 8192 })];
        let mut out = vec![VstMidiEvent::default(); 8];
        // First piece of 2048 frames: only the note on.
        let (n, next) = pack_events(&evs, 0, 0, 2048, false, &mut out);
        assert_eq!((n, next), (1, 1));
        assert_eq!(out[0].kind, kVstMidiType);
        assert_eq!(out[0].byteSize, 32);
        assert_eq!(out[0].deltaFrames, 10);
        assert_eq!(out[0].midiData, [0x92, 60, 100, 0]);
        // Second piece starts at frame 2048 and is the last: the note off lands
        // at 3000 - 2048, and the bend past the end plays on the last frame.
        let (n, next) = pack_events(&evs, next, 2048, 2000, true, &mut out);
        assert_eq!((n, next), (2, 3));
        assert_eq!(out[0].deltaFrames, 952);
        assert_eq!(out[0].midiData, [0x82, 60, 0, 0]);
        assert_eq!(out[1].deltaFrames, 1999);
        assert_eq!(out[1].midiData, [0xE2, 0, 64, 0]);
    }

    #[test]
    fn a_full_event_list_drops_the_extras_and_moves_on() {
        use crate::miditrack::Ev;
        let ev = Ev::Cc { ch: 0, num: 64, val: 127 };
        let evs = [timed(0, ev), timed(1, ev), timed(2, ev)];
        let mut out = vec![VstMidiEvent::default(); 2];
        assert_eq!(pack_events(&evs, 0, 0, 64, true, &mut out), (2, 3));
        assert_eq!(pack_events(&[], 0, 0, 64, true, &mut out), (0, 0));
    }

    #[test]
    fn time_info_is_sane() {
        let c = HostCtx::new(48_000.0);
        c.advance(96_000);
        let t = c.time_info();
        assert_eq!(t.sampleRate, 48_000.0);
        assert_eq!(t.tempo, crate::fx::tempo_bpm() as f64);
        assert_eq!(t.tempo, 120.0, "120 BPM is the default tempo");
        // Two seconds at 120 bpm is four beats: one bar.
        assert!((t.ppqPos - 4.0).abs() < 1e-9);
        assert_eq!(t.barStartPos, 4.0);
        assert!(t.flags & kVstTempoValid != 0);
    }

    #[test]
    fn plugin_strings_are_bounded() {
        unsafe {
            // No NUL anywhere: the read stops at the cap instead of running on.
            let buf = [b'a'; 300];
            assert_eq!(get_str(buf.as_ptr() as *const c_void).len(), 256);
            let mut out = [b'x'; 4];
            put_str(out.as_mut_ptr() as *mut c_void, "hi", 0);
            assert_eq!(&out, b"xxxx");
        }
    }

    #[test]
    fn callback_checks_the_signature_before_trusting_a_plugin() {
        unsafe {
            let ctx = Box::new(HostCtx::new(44_100.0));
            let key = &*ctx as *const HostCtx as usize;
            ctxs_lock().push(key);
            let eff: *mut AEffect = Box::into_raw(Box::new(std::mem::zeroed::<AEffect>()));
            (*eff).magic = MAGIC;
            (*eff).user = key as *mut c_void;
            assert_eq!(host_callback(eff, audioMasterGetSampleRate, 0, 0, std::ptr::null_mut(), 0.0), 44_100);
            let p = host_callback(eff, audioMasterGetTime, 0, 0, std::ptr::null_mut(), 0.0);
            assert_ne!(p, 0);
            assert_eq!((*(p as *const VstTimeInfo)).sampleRate, 44_100.0);
            // The same pointer with a wrong signature is not trusted.
            (*eff).magic = 0;
            assert_eq!(host_callback(eff, audioMasterGetSampleRate, 0, 0, std::ptr::null_mut(), 0.0), 48_000);
            ctxs_lock().retain(|k| *k != key);
            drop(Box::from_raw(eff));
        }
    }

    #[test]
    fn zero_frame_pieces_do_not_panic() {
        use crate::miditrack::Ev;
        let evs = [timed(0, Ev::NoteOn { ch: 0, pitch: 60, vel: 100 })];
        let mut out = vec![VstMidiEvent::default(); 2];
        let (n, next) = pack_events(&evs, 0, 0, 0, true, &mut out);
        assert_eq!((n, next), (1, 1));
        assert_eq!(out[0].deltaFrames, 0);
    }

    // ---------------------------------------------------- fabricated plugins

    unsafe extern "C" fn fake_dispatch(_e: *mut AEffect, _op: i32, _i: i32, _v: isize, _p: *mut c_void, _o: f32) -> isize {
        0
    }

    /// Works on the output buffers in place, ignoring the inputs: only
    /// sounds if the host seeded the outputs with the input first.
    unsafe extern "C" fn halve_in_place(e: *mut AEffect, _ins: *mut *mut f32, outs: *mut *mut f32, n: i32) {
        let count = if e.is_null() { 1 } else { (*e).numOutputs.max(1) };
        for j in 0..count {
            let o = *outs.add(j as usize);
            for a in 0..n {
                *o.add(a as usize) *= 0.5;
            }
        }
    }

    static DUAL_CALLS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

    /// Adds ten per call, so each channel's run can be told apart.
    unsafe extern "C" fn add_per_call(_e: *mut AEffect, ins: *mut *mut f32, outs: *mut *mut f32, n: i32) {
        let k = DUAL_CALLS.fetch_add(1, Ordering::Relaxed) as f32 * 10.0;
        let (i, o) = (*ins, *outs);
        for a in 0..n {
            *o.add(a as usize) = *i.add(a as usize) + k;
        }
    }

    fn fake_instance(inputs: i32, outputs: i32, process: Option<Process>, replacing: Option<Process>) -> (Arc<Instance>, *mut AEffect) {
        unsafe {
            let eff: *mut AEffect = Box::into_raw(Box::new(std::mem::zeroed::<AEffect>()));
            (*eff).magic = MAGIC;
            (*eff).dispatcher = Some(fake_dispatch);
            (*eff).process = process;
            (*eff).processReplacing = replacing;
            (*eff).numInputs = inputs;
            (*eff).numOutputs = outputs;
            let inst = Instance {
                eff,
                ctx: Box::new(HostCtx::new(48_000.0)),
                path: PathBuf::from("fake.dll"),
                name: "fake".into(),
                facts: Facts { inputs, outputs, ..Default::default() },
                latency: AtomicU32::new(0),
                window: std::sync::atomic::AtomicBool::new(false),
                lock: Mutex::new(()),
                state_warning: String::new(),
                started: false,
            };
            (Arc::new(inst), eff)
        }
    }

    #[test]
    fn legacy_outputs_are_seeded_with_the_input() {
        let (inst, _eff) = fake_instance(2, 2, Some(halve_in_place), None);
        let mut r = Runner::new(inst);
        let mut buf = vec![1.0f32, 2.0, 1.0, 2.0];
        r.process(&mut buf, 2);
        assert_eq!(buf, vec![0.5, 1.0, 0.5, 1.0]);
    }

    #[test]
    fn mono_plugin_runs_once_per_channel() {
        DUAL_CALLS.store(0, Ordering::Relaxed);
        let (inst, _eff) = fake_instance(1, 1, None, Some(add_per_call));
        let mut r = Runner::new(inst);
        let mut buf = vec![1.0f32, 2.0, 1.0, 2.0];
        r.process(&mut buf, 2);
        // Left ran first (+0), right second (+10): the sides were not summed.
        assert_eq!(buf, vec![1.0, 12.0, 1.0, 12.0]);
    }

    #[test]
    fn io_change_rebuilds_the_buffers_and_keeps_position() {
        let (inst, eff) = fake_instance(2, 2, None, Some(halve_in_place));
        let mut r = Runner::new(Arc::clone(&inst));
        let mut buf = vec![0.0f32; 8];
        r.process(&mut buf, 2);
        assert_eq!(r.pos, 4);
        unsafe {
            (*eff).numInputs = 1;
            (*eff).numOutputs = 1;
        }
        inst.ctx.io_dirty.store(true, Ordering::Relaxed);
        r.process(&mut buf, 2);
        assert_eq!(r.ins.len(), 1);
        assert_eq!(r.outs.len(), 1);
        assert_eq!(r.pos, 8);
    }

    #[test]
    fn absurd_io_change_passes_sound_dry() {
        let (inst, eff) = fake_instance(2, 2, None, Some(add_per_call));
        let mut r = Runner::new(Arc::clone(&inst));
        unsafe {
            (*eff).numOutputs = 999;
        }
        inst.ctx.io_dirty.store(true, Ordering::Relaxed);
        let mut buf = vec![1.0f32; 8];
        r.process(&mut buf, 2);
        // Not handed arrays it would overrun: the block is untouched.
        assert_eq!(buf, vec![1.0f32; 8]);
    }
}
