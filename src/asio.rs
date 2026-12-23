//! A small ASIO host. Etcher takes the seat Ableton had on an ASIO driver (the
//! sound router's "VB-Matrix VASIO-32"), so every route the router makes keeps
//! working with nothing changed on the router side.
//!
//! Names: an input is `asio:<driver>` and hands the engine every channel, so a
//! track picks its pair with its `input` ("3/4"). An output is
//! `asio:<driver> 3/4` (a pair) or `asio:<driver> 5` (one channel); a bare
//! driver name means 1/2.
//!
//! One driver per process: ASIO calls back with no context pointer, so the
//! callbacks find the running host through a global. The driver lives on its own
//! thread, which loads it, starts it, pumps its window messages, and takes it
//! down again once nothing has used it for a few seconds, the driver asks to be
//! reset, or it stops calling back (the router closed).
//!
//! The engine never waits on the driver. Each open input gets its own ring that
//! the callback fills with every channel, interleaved. Each open output gets a
//! ring that the callback empties into its channels, with silence when it runs
//! dry.

use crate::applog;
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::GUID;

pub const PREFIX: &str = "asio:";

/// How long a driver nobody uses stays loaded, so a quick close and reopen
/// (a rate change, a new session) doesn't restart it.
const LINGER: Duration = Duration::from_secs(5);
/// No callback for this long means the driver stopped (the router closed).
const STALL: Duration = Duration::from_secs(2);
/// After a failure, wait this long before loading the driver again.
const BACKOFF: Duration = Duration::from_secs(5);

/// Set after every driver block, so the engine can wake right then and keep only
/// one block in hand (the way a DAW works) instead of polling with a safety margin.
static WAKE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

fn wake_event() -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::System::Threading::CreateEventW;
    let h = *WAKE.get_or_init(|| unsafe { CreateEventW(None, false, false, None).map(|h| h.0 as usize).unwrap_or(0) });
    (h != 0).then(|| windows::Win32::Foundation::HANDLE(h as *mut c_void))
}

/// Driver blocks where an output ring held less than a block: the callback had
/// to play silence because the mix was late. One per block, however many
/// outputs ran short in it. Counted in the callback, no locks.
static UNDERRUNS: AtomicU64 = AtomicU64::new(0);

/// How many blocks ran short since the program started.
pub fn underruns() -> u64 {
    UNDERRUNS.load(Ordering::Relaxed)
}

/// Blocks the callback dropped because the ports lock was held by an
/// open/close: nothing was handed out and the outputs played silence.
static DROPPED_BLOCKS: AtomicU64 = AtomicU64::new(0);

pub fn dropped_blocks() -> u64 {
    DROPPED_BLOCKS.load(Ordering::Relaxed)
}

/// Input blocks that did not fit their ring and were thrown away.
static INPUT_DROPPED: AtomicU64 = AtomicU64::new(0);

pub fn input_drops() -> u64 {
    INPUT_DROPPED.load(Ordering::Relaxed)
}

/// Sample rate Etcher wants the driver to run at when it next loads; 0 asks
/// for the driver's own current rate. Set from Settings by the server layer.
static WANTED_RATE: AtomicU32 = AtomicU32::new(0);

pub fn set_wanted_rate(rate: u32) {
    WANTED_RATE.store(if rate == 0 { 0 } else { rate.clamp(8_000, 768_000) }, Ordering::Relaxed);
}

pub fn wanted_rate() -> u32 {
    WANTED_RATE.load(Ordering::Relaxed)
}

/// Driver blocks that came more than half a block late, and the longest gap
/// between two blocks. This shows whether the driver (and whatever feeds it)
/// kept time, apart from whether the mix did.
static DRIVER_LATE: AtomicU64 = AtomicU64::new(0);
static WORST_GAP_US: AtomicU64 = AtomicU64::new(0);
static PREV_CALL: AtomicU64 = AtomicU64::new(0);

pub fn driver_late() -> u64 {
    DRIVER_LATE.load(Ordering::Relaxed)
}

pub fn worst_gap_ms() -> f32 {
    WORST_GAP_US.load(Ordering::Relaxed) as f32 / 1000.0
}

/// When the driver last handed over a block, in microseconds since `clock()`
/// began; 0 until the first block.
static LAST_BLOCK: AtomicU64 = AtomicU64::new(0);

fn clock() -> Instant {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *T0.get_or_init(Instant::now)
}

/// Time since the driver last handed over a block, if it has.
pub fn since_block() -> Option<Duration> {
    let at = LAST_BLOCK.load(Ordering::Relaxed);
    (at != 0).then(|| clock().elapsed().saturating_sub(Duration::from_micros(at)))
}

/// Wait for the next driver block, at most `ms` milliseconds. True when a
/// block woke us, false when the wait ran out.
pub fn wait_block(ms: u32) -> bool {
    match wake_event() {
        Some(h) => unsafe { windows::Win32::System::Threading::WaitForSingleObject(h, ms) == windows::Win32::Foundation::WAIT_OBJECT_0 },
        None => {
            std::thread::sleep(Duration::from_millis(ms as u64));
            false
        }
    }
}

// ------------------------------------------------------------- names

/// The driver part of "asio:Driver Name 3/4", if the name is an ASIO one.
pub fn strip(name: &str) -> Option<&str> {
    let t = name.trim();
    match t.get(..PREFIX.len()) {
        Some(p) if p.eq_ignore_ascii_case(PREFIX) => Some(t[PREFIX.len()..].trim()),
        _ => None,
    }
}

pub fn is_asio(name: &str) -> bool {
    strip(name).is_some()
}

fn parse_chans(t: &str) -> Option<(usize, usize)> {
    if let Some((a, b)) = t.split_once('/') {
        let (a, b): (usize, usize) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        (a >= 1 && b == a + 1).then_some((a - 1, 2))
    } else {
        let a: usize = t.parse().ok()?;
        (a >= 1).then_some((a - 1, 1))
    }
}

/// "VB-Matrix VASIO-32 3/4" -> ("VB-Matrix VASIO-32", Some((2, 2))): the first
/// channel counted from 0, and how many. A plain number is one channel.
pub fn split_channels(s: &str) -> (&str, Option<(usize, usize)>) {
    let s = s.trim();
    if let Some((head, last)) = s.rsplit_once(char::is_whitespace) {
        if let Some(c) = parse_chans(last) {
            return (head.trim(), Some(c));
        }
    }
    (s, None)
}

/// One spelling of an output, so the engine can dedup before opening:
/// a bare driver name and "Driver 1/2" are the same pair.
/// "asio:VB-Matrix VASIO-32" -> "asio:VB-Matrix VASIO-32 1/2".
pub fn canonical_output(name: &str) -> Option<String> {
    let d = strip(name)?;
    let (driver, chans) = split_channels(d);
    let (first, ch) = chans.unwrap_or((0, 2));
    Some(format!("{}:{} {}", PREFIX.trim_end_matches(':'), driver.trim(), label(first, ch)))
}

// ------------------------------------------------------------- the ring

/// One writer, one reader, no locks. Positions only grow; a slot is pos % len.
pub struct Ring {
    buf: Box<[UnsafeCell<f32>]>,
    head: AtomicUsize,
    tail: AtomicUsize,
}

unsafe impl Sync for Ring {}
unsafe impl Send for Ring {}

impl Ring {
    pub fn new(len: usize) -> Self {
        Ring { buf: (0..len.max(1)).map(|_| UnsafeCell::new(0.0)).collect(), head: AtomicUsize::new(0), tail: AtomicUsize::new(0) }
    }

    fn cap(&self) -> usize {
        self.buf.len()
    }

    pub fn len(&self) -> usize {
        self.head.load(Ordering::Acquire).wrapping_sub(self.tail.load(Ordering::Acquire))
    }

    pub fn space(&self) -> usize {
        self.cap() - self.len()
    }

    /// Has the writer put anything in yet?
    fn fed(&self) -> bool {
        self.head.load(Ordering::Relaxed) != 0
    }

    /// Writer side. Writes whole frames of `ch` samples, as many as fit.
    pub fn push(&self, data: &[f32], ch: usize) -> usize {
        let ch = ch.max(1);
        let h = self.head.load(Ordering::Relaxed);
        let t = self.tail.load(Ordering::Acquire);
        let free = self.cap() - h.wrapping_sub(t);
        let k = data.len().min(free) / ch * ch;
        let cap = self.cap();
        for (i, v) in data[..k].iter().enumerate() {
            unsafe { *self.buf[h.wrapping_add(i) % cap].get() = *v };
        }
        self.head.store(h.wrapping_add(k), Ordering::Release);
        k
    }

    /// Reader side. Fills the front of `out` and returns how many.
    pub fn pop(&self, out: &mut [f32]) -> usize {
        let t = self.tail.load(Ordering::Relaxed);
        let h = self.head.load(Ordering::Acquire);
        let k = out.len().min(h.wrapping_sub(t));
        let cap = self.cap();
        for (i, d) in out[..k].iter_mut().enumerate() {
            *d = unsafe { *self.buf[t.wrapping_add(i) % cap].get() };
        }
        self.tail.store(t.wrapping_add(k), Ordering::Release);
        k
    }

    /// Reader side: append everything waiting.
    pub fn drain_into(&self, out: &mut Vec<f32>) -> usize {
        let k = self.len();
        let start = out.len();
        out.resize(start + k, 0.0);
        let got = self.pop(&mut out[start..]);
        out.truncate(start + got);
        got
    }
}

// ------------------------------------------------------------- the driver's API

#[repr(C)]
struct Drv {
    vtbl: *const Vtbl,
}

type Hr<T = i32> = unsafe extern "system" fn(*mut Drv) -> T;

#[repr(C)]
#[allow(dead_code)]
struct Vtbl {
    query_interface: unsafe extern "system" fn(*mut Drv, *const GUID, *mut *mut c_void) -> i32,
    add_ref: Hr<u32>,
    release: Hr<u32>,
    init: unsafe extern "system" fn(*mut Drv, *mut c_void) -> i32,
    get_driver_name: unsafe extern "system" fn(*mut Drv, *mut u8),
    get_driver_version: Hr,
    get_error_message: unsafe extern "system" fn(*mut Drv, *mut u8),
    start: Hr,
    stop: Hr,
    get_channels: unsafe extern "system" fn(*mut Drv, *mut i32, *mut i32) -> i32,
    get_latencies: unsafe extern "system" fn(*mut Drv, *mut i32, *mut i32) -> i32,
    get_buffer_size: unsafe extern "system" fn(*mut Drv, *mut i32, *mut i32, *mut i32, *mut i32) -> i32,
    can_sample_rate: unsafe extern "system" fn(*mut Drv, f64) -> i32,
    get_sample_rate: unsafe extern "system" fn(*mut Drv, *mut f64) -> i32,
    set_sample_rate: unsafe extern "system" fn(*mut Drv, f64) -> i32,
    get_clock_sources: unsafe extern "system" fn(*mut Drv, *mut c_void, *mut i32) -> i32,
    set_clock_source: unsafe extern "system" fn(*mut Drv, i32) -> i32,
    get_sample_position: unsafe extern "system" fn(*mut Drv, *mut c_void, *mut c_void) -> i32,
    get_channel_info: unsafe extern "system" fn(*mut Drv, *mut ChannelInfo) -> i32,
    create_buffers: unsafe extern "system" fn(*mut Drv, *mut BufferInfo, i32, i32, *const Callbacks) -> i32,
    dispose_buffers: Hr,
    control_panel: Hr,
    future: unsafe extern "system" fn(*mut Drv, i32, *mut c_void) -> i32,
    output_ready: Hr,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BufferInfo {
    is_input: i32,
    channel: i32,
    buffers: [*mut c_void; 2],
}

#[repr(C)]
struct ChannelInfo {
    channel: i32,
    is_input: i32,
    is_active: i32,
    group: i32,
    kind: i32,
    name: [u8; 32],
}

#[repr(C)]
struct Callbacks {
    buffer_switch: unsafe extern "C" fn(i32, i32),
    rate_changed: unsafe extern "C" fn(f64),
    message: unsafe extern "C" fn(i32, i32, *mut c_void, *mut f64) -> i32,
    buffer_switch_time_info: unsafe extern "C" fn(*mut c_void, i32, i32) -> *mut c_void,
}

const ASE_OK: i32 = 0;
const ASE_SUCCESS: i32 = 0x3f48_47a0;

const T_I16: i32 = 16;
const T_I24: i32 = 17;
const T_I32: i32 = 18;
const T_F32: i32 = 19;
const T_F64: i32 = 20;
const T_I32_16: i32 = 24;
const T_I32_18: i32 = 25;
const T_I32_20: i32 = 26;
const T_I32_24: i32 = 27;

fn supported(kind: i32) -> bool {
    matches!(kind, T_I16 | T_I24 | T_I32 | T_F32 | T_F64 | T_I32_16 | T_I32_18 | T_I32_20 | T_I32_24)
}

fn ok(e: i32) -> bool {
    e == ASE_OK || e == ASE_SUCCESS
}

fn why(e: i32) -> &'static str {
    match e {
        -1000 => "no input or output is there",
        -999 => "the hardware isn't working",
        -998 => "a setting was refused",
        -997 => "it's in the wrong mode",
        -996 => "its clock isn't moving",
        -995 => "it has no clock",
        -994 => "it ran out of memory",
        _ => "it refused",
    }
}

/// What to ask the driver to change to, if anything. A wanted rate (from
/// Settings) wins; with none wanted, only a driver reporting no rate at all
/// is asked to run at 48 kHz. None means leave the rate as reported.
fn plan_rate(reported: f64, wanted: u32) -> Option<u32> {
    if wanted > 0 {
        (reported.round() as i64 != wanted as i64).then_some(wanted)
    } else if !(reported > 0.0) {
        Some(48_000)
    } else {
        None
    }
}

/// The driver's preferred block size, kept inside the range it allows.
/// A range of 0..0 (or an inverted one) means it did not say.
fn clamp_pref(pref: i32, mn: i32, mx: i32) -> i32 {
    if mn > 0 && mx >= mn {
        pref.clamp(mn, mx)
    } else {
        pref
    }
}

#[link(name = "ole32")]
extern "system" {
    fn CoCreateInstance(clsid: *const GUID, outer: *mut c_void, ctx: u32, iid: *const GUID, out: *mut *mut c_void) -> i32;
}

const CLSCTX_INPROC_SERVER: u32 = 1;

// ------------------------------------------------------------- drivers on this PC

#[derive(Clone, Debug)]
pub struct Driver {
    pub name: String,
    clsid: GUID,
}

fn parse_guid(s: &str) -> Option<GUID> {
    let s = s.trim().trim_start_matches('{').trim_end_matches('}');
    let p: Vec<&str> = s.split('-').collect();
    if p.len() != 5 || p[1].len() != 4 || p[2].len() != 4 || p[3].len() != 4 || p[4].len() != 12 {
        return None;
    }
    let d1 = u32::from_str_radix(p[0], 16).ok()?;
    let d2 = u16::from_str_radix(p[1], 16).ok()?;
    let d3 = u16::from_str_radix(p[2], 16).ok()?;
    let tail = format!("{}{}", p[3], p[4]);
    let mut d4 = [0u8; 8];
    for (i, b) in d4.iter_mut().enumerate() {
        *b = u8::from_str_radix(tail.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(GUID::from_values(d1, d2, d3, d4))
}

/// The ASIO drivers installed, from HKLM\SOFTWARE\ASIO.
pub fn drivers() -> Vec<Driver> {
    use windows::core::{w, PCWSTR, PWSTR};
    use windows::Win32::System::Registry::*;
    let mut out = Vec::new();
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\ASIO"), 0, KEY_READ, &mut root).0 != 0 {
            return out;
        }
        let mut i = 0u32;
        loop {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            let r = RegEnumKeyExW(root, i, PWSTR(name.as_mut_ptr()), &mut len, None, PWSTR::null(), None, None);
            if r.0 != 0 {
                break;
            }
            i += 1;
            let key_name = String::from_utf16_lossy(&name[..len as usize]);
            let mut sub: Vec<u16> = key_name.encode_utf16().collect();
            sub.push(0);
            let mut data = [0u16; 128];
            let mut size = (data.len() * 2) as u32;
            let r = RegGetValueW(
                root,
                PCWSTR(sub.as_ptr()),
                w!("CLSID"),
                RRF_RT_REG_SZ,
                None,
                Some(data.as_mut_ptr() as *mut c_void),
                Some(&mut size),
            );
            if r.0 != 0 {
                continue;
            }
            let end = data.iter().position(|c| *c == 0).unwrap_or(data.len());
            if let Some(clsid) = parse_guid(&String::from_utf16_lossy(&data[..end])) {
                out.push(Driver { name: key_name, clsid });
            }
        }
        let _ = RegCloseKey(root);
    }
    out
}

fn find_driver(want: &str) -> Result<Driver, String> {
    let all = drivers();
    let w = want.trim().to_lowercase();
    if let Some(d) = all.iter().find(|d| d.name.to_lowercase() == w) {
        return Ok(d.clone());
    }
    let hits: Vec<&Driver> = all.iter().filter(|d| d.name.to_lowercase().contains(&w)).collect();
    match hits.as_slice() {
        [d] => Ok((*d).clone()),
        [] => Err(format!("No ASIO driver called \"{want}\"")),
        _ => Err(format!("\"{want}\" matches more than one ASIO driver")),
    }
}

// ------------------------------------------------------------- the running host

struct Port {
    id: u64,
    first: usize,
    ch: usize,
    ring: Arc<Ring>,
}

#[derive(Default)]
struct Ports {
    ins: Vec<Port>,
    outs: Vec<Port>,
}

struct Shared {
    driver: String,
    drv: *mut Drv,
    n_in: usize,
    n_out: usize,
    /// Live rate: the rate-change callback writes the new one here before
    /// the reset tears this host down, so readers never see a stale rate.
    rate: AtomicU32,
    frames: usize,
    /// Output ports currently open (the callback counts a dropped block as
    /// an underrun only when something was meant to play).
    n_out_ports: AtomicUsize,
    in_kinds: Vec<i32>,
    out_kinds: Vec<i32>,
    bufs: Vec<BufferInfo>,
    out_ready: bool,
    ports: Mutex<Ports>,
    // Only the callback touches these.
    scratch: UnsafeCell<Vec<f32>>,
    acc: UnsafeCell<Vec<f32>>,
    alive: AtomicBool,
    reset: AtomicBool,
    users: AtomicUsize,
    calls: AtomicU64,
    next_id: AtomicU64,
    gone: Mutex<String>,
}

unsafe impl Sync for Shared {}
unsafe impl Send for Shared {}

impl Shared {
    fn rate(&self) -> u32 {
        self.rate.load(Ordering::Relaxed)
    }

    fn dead(&self) -> Option<String> {
        if self.alive.load(Ordering::Acquire) {
            None
        } else {
            Some(self.gone.lock().map(|g| g.clone()).unwrap_or_default())
        }
    }
}

static CB: AtomicPtr<Shared> = AtomicPtr::new(null_mut());

/// Null `slot` only if it still points at `mine`. A replacement host may
/// already have stored its own pointer by the time an old host tears down;
/// clearing unconditionally would strand the new driver with no callbacks.
fn clear_if_current<T>(slot: &AtomicPtr<T>, mine: *mut T) -> bool {
    let mut cur = slot.load(Ordering::Acquire);
    loop {
        if cur != mine {
            return false;
        }
        match slot.compare_exchange_weak(cur, null_mut(), Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(actual) => cur = actual,
        }
    }
}

static HOST: Mutex<Option<Arc<Shared>>> = Mutex::new(None);
static FAILED: Mutex<Option<(Instant, String, String)>> = Mutex::new(None);

unsafe fn get(buf: *const u8, kind: i32, i: usize) -> f32 {
    match kind {
        T_I16 => (buf as *const i16).add(i).read_unaligned() as f32 / 32_768.0,
        T_I24 => {
            let p = buf.add(i * 3);
            let v = (p.read() as i32) | ((p.add(1).read() as i32) << 8) | ((p.add(2).read() as i8 as i32) << 16);
            v as f32 / 8_388_608.0
        }
        T_I32 => ((buf as *const i32).add(i).read_unaligned() as f64 / 2_147_483_648.0) as f32,
        T_F32 => (buf as *const f32).add(i).read_unaligned(),
        T_F64 => (buf as *const f64).add(i).read_unaligned() as f32,
        T_I32_16 => (buf as *const i32).add(i).read_unaligned() as f32 / 32_768.0,
        T_I32_18 => (buf as *const i32).add(i).read_unaligned() as f32 / 131_072.0,
        T_I32_20 => (buf as *const i32).add(i).read_unaligned() as f32 / 524_288.0,
        T_I32_24 => (buf as *const i32).add(i).read_unaligned() as f32 / 8_388_608.0,
        _ => 0.0,
    }
}

/// Sound ready for kind `kind`: non-finite becomes silence, integer kinds
/// clamp to full scale, float kinds pass through (the driver saturates).
fn put_value(kind: i32, v: f32) -> f32 {
    if !v.is_finite() {
        0.0
    } else if matches!(kind, T_F32 | T_F64) {
        v
    } else {
        v.clamp(-1.0, 1.0)
    }
}

unsafe fn put(buf: *mut u8, kind: i32, i: usize, v: f32) {
    let v = put_value(kind, v);
    match kind {
        T_I16 => (buf as *mut i16).add(i).write_unaligned((v * 32_767.0) as i16),
        T_I24 => {
            let x = (v * 8_388_607.0) as i32;
            let p = buf.add(i * 3);
            p.write(x as u8);
            p.add(1).write((x >> 8) as u8);
            p.add(2).write((x >> 16) as u8);
        }
        T_I32 => (buf as *mut i32).add(i).write_unaligned((v as f64 * 2_147_483_647.0) as i32),
        T_F32 => (buf as *mut f32).add(i).write_unaligned(v),
        T_F64 => (buf as *mut f64).add(i).write_unaligned(v as f64),
        T_I32_16 => (buf as *mut i32).add(i).write_unaligned((v * 32_767.0) as i32),
        T_I32_18 => (buf as *mut i32).add(i).write_unaligned((v * 131_071.0) as i32),
        T_I32_20 => (buf as *mut i32).add(i).write_unaligned((v * 524_287.0) as i32),
        T_I32_24 => (buf as *mut i32).add(i).write_unaligned((v * 8_388_607.0) as i32),
        _ => {}
    }
}

/// One driver block: hand the inputs out, gather the outputs in.
unsafe fn process(sh: &Shared, idx: usize) {
    sh.calls.fetch_add(1, Ordering::Relaxed);
    let n = sh.frames;
    let at = (clock().elapsed().as_micros() as u64).max(1);
    let prev = PREV_CALL.swap(at, Ordering::Relaxed);
    let gap = at.saturating_sub(prev);
    // A gap of half a second or more is the driver stopping and starting, not lateness.
    if prev != 0 && gap < 500_000 {
        if gap > n as u64 * 1_500_000 / sh.rate().max(1) as u64 {
            DRIVER_LATE.fetch_add(1, Ordering::Relaxed);
        }
        WORST_GAP_US.fetch_max(gap, Ordering::Relaxed);
    }
    let (ni, no) = (sh.n_in, sh.n_out);
    let scratch = &mut *sh.scratch.get();
    let acc = &mut *sh.acc.get();
    let idx = idx & 1;
    let ports = sh.ports.try_lock().ok();
    if ports.is_none() {
        // An open/close holds the lock: this whole block plays silence and
        // records nothing. Count it (as an underrun when outputs are open,
        // so it lands in the engine's glitch count) instead of losing it.
        DROPPED_BLOCKS.fetch_add(1, Ordering::Relaxed);
        if sh.n_out_ports.load(Ordering::Relaxed) > 0 {
            UNDERRUNS.fetch_add(1, Ordering::Relaxed);
        }
    }

    if let Some(p) = ports.as_ref() {
        if !p.ins.is_empty() && ni > 0 {
            for c in 0..ni {
                let b = sh.bufs[c].buffers[idx] as *const u8;
                let kind = sh.in_kinds[c];
                for f in 0..n {
                    scratch[f * ni + c] = get(b, kind, f);
                }
            }
            for port in &p.ins {
                if port.ring.space() >= n * ni {
                    port.ring.push(&scratch[..n * ni], ni);
                } else {
                    INPUT_DROPPED.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    acc[..n * no].fill(0.0);
    let mut short = false;
    if let Some(p) = ports.as_ref() {
        for port in &p.outs {
            let got = port.ring.pop(&mut scratch[..n * port.ch]);
            short |= got < n * port.ch && port.ring.fed();
            for f in 0..got / port.ch {
                for k in 0..port.ch {
                    let c = port.first + k;
                    if c < no {
                        acc[c * n + f] += scratch[f * port.ch + k];
                    }
                }
            }
        }
    }
    drop(ports);
    if short {
        UNDERRUNS.fetch_add(1, Ordering::Relaxed);
    }

    for c in 0..no {
        let b = sh.bufs[ni + c].buffers[idx] as *mut u8;
        let kind = sh.out_kinds[c];
        for f in 0..n {
            put(b, kind, f, acc[c * n + f]);
        }
    }
    if sh.out_ready {
        ((*(*sh.drv).vtbl).output_ready)(sh.drv);
    }
    LAST_BLOCK.store((clock().elapsed().as_micros() as u64).max(1), Ordering::Relaxed);
    if let Some(h) = wake_event() {
        let _ = windows::Win32::System::Threading::SetEvent(h);
    }
}

unsafe extern "C" fn cb_switch(idx: i32, _direct: i32) {
    let p = CB.load(Ordering::Acquire);
    if !p.is_null() {
        process(&*p, idx as usize);
    }
}

unsafe extern "C" fn cb_switch_time(params: *mut c_void, idx: i32, direct: i32) -> *mut c_void {
    cb_switch(idx, direct);
    params
}

unsafe extern "C" fn cb_rate(rate: f64) {
    let p = CB.load(Ordering::Acquire);
    if !p.is_null() {
        // Record the new rate now: readers comparing against the engine
        // rate must see it before the reset below replaces this host.
        if rate > 0.0 {
            (*p).rate.store(rate.round() as u32, Ordering::Relaxed);
        }
        (*p).reset.store(true, Ordering::Release);
    }
}

unsafe extern "C" fn cb_message(sel: i32, value: i32, _msg: *mut c_void, _opt: *mut f64) -> i32 {
    let reset = || {
        let p = CB.load(Ordering::Acquire);
        if !p.is_null() {
            unsafe { (*p).reset.store(true, Ordering::Release) };
        }
    };
    match sel {
        // Which of these do we answer?
        1 => matches!(value, 2..=6) as i32,
        // Host engine version.
        2 => 2,
        // Reset request, buffer size change.
        3 | 4 => {
            reset();
            1
        }
        // Resync, latency change: nothing to redo here.
        5 | 6 => 1,
        _ => 0,
    }
}

static CALLBACKS: Callbacks = Callbacks {
    buffer_switch: cb_switch,
    rate_changed: cb_rate,
    message: cb_message,
    buffer_switch_time_info: cb_switch_time,
};

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).trim().to_string()
}

/// Release the driver unless the load got all the way.
struct Loaded(*mut Drv, bool);

impl Drop for Loaded {
    fn drop(&mut self) {
        if !self.1 && !self.0.is_null() {
            unsafe { ((*(*self.0).vtbl).release)(self.0) };
        }
    }
}

unsafe fn load(d: &Driver) -> Result<(*mut Drv, Arc<Shared>), String> {
    let mut p: *mut c_void = null_mut();
    let hr = CoCreateInstance(&d.clsid, null_mut(), CLSCTX_INPROC_SERVER, &d.clsid, &mut p);
    if hr < 0 || p.is_null() {
        return Err(format!("Can't load the {} driver (error {:#010x})", d.name, hr as u32));
    }
    let drv = p as *mut Drv;
    let mut guard = Loaded(drv, false);
    let vt = &*(*drv).vtbl;
    if (vt.init)(drv, null_mut()) == 0 {
        let mut msg = [0u8; 128];
        (vt.get_error_message)(drv, msg.as_mut_ptr());
        return Err(format!("The {} driver won't start: {}", d.name, cstr(&msg)));
    }
    let (mut ni, mut no) = (0i32, 0i32);
    let e = (vt.get_channels)(drv, &mut ni, &mut no);
    if !ok(e) || ni < 0 || no < 0 || ni + no == 0 {
        return Err(format!("The {} driver has no channels ({})", d.name, why(e)));
    }
    let (mut mn, mut mx, mut pref, mut gran) = (0i32, 0i32, 0i32, 0i32);
    let e = (vt.get_buffer_size)(drv, &mut mn, &mut mx, &mut pref, &mut gran);
    if !ok(e) || pref <= 0 {
        return Err(format!("The {} driver won't say its block size ({})", d.name, why(e)));
    }
    let mut rate = 0f64;
    let _ = (vt.get_sample_rate)(drv, &mut rate);
    let wanted = wanted_rate();
    if let Some(want) = plan_rate(rate, wanted) {
        if wanted > 0 && !ok((vt.can_sample_rate)(drv, want as f64)) {
            return Err(format!("The {} driver can't run at {} Hz", d.name, want));
        }
        let e = (vt.set_sample_rate)(drv, want as f64);
        if !ok(e) {
            return Err(format!("The {} driver won't run at {} Hz ({})", d.name, want, why(e)));
        }
        let _ = (vt.get_sample_rate)(drv, &mut rate);
    }
    if !(rate > 0.0) {
        return Err(format!("The {} driver won't say its sample rate", d.name));
    }
    let pref = clamp_pref(pref, mn, mx);
    let kinds = |input: bool, count: i32| -> Result<Vec<i32>, String> {
        let mut v = Vec::new();
        for c in 0..count {
            let mut ci = ChannelInfo { channel: c, is_input: input as i32, is_active: 0, group: 0, kind: 0, name: [0; 32] };
            let e = (vt.get_channel_info)(drv, &mut ci);
            if !ok(e) {
                return Err(format!("The {} driver won't describe channel {} ({})", d.name, c + 1, why(e)));
            }
            if !supported(ci.kind) {
                return Err(format!("The {} driver uses a sample format Etcher can't read ({})", d.name, ci.kind));
            }
            v.push(ci.kind);
        }
        Ok(v)
    };
    let in_kinds = kinds(true, ni)?;
    let out_kinds = kinds(false, no)?;
    let mut bufs: Vec<BufferInfo> = (0..ni)
        .map(|c| BufferInfo { is_input: 1, channel: c, buffers: [null_mut(); 2] })
        .chain((0..no).map(|c| BufferInfo { is_input: 0, channel: c, buffers: [null_mut(); 2] }))
        .collect();
    let e = (vt.create_buffers)(drv, bufs.as_mut_ptr(), ni + no, pref, &CALLBACKS);
    if !ok(e) {
        return Err(format!("The {} driver won't make its buffers ({})", d.name, why(e)));
    }
    let out_ready = ok((vt.output_ready)(drv));
    let frames = pref as usize;
    let (ni, no) = (ni as usize, no as usize);
    let sh = Arc::new(Shared {
        driver: d.name.clone(),
        drv,
        n_in: ni,
        n_out: no,
        rate: AtomicU32::new(rate.round() as u32),
        n_out_ports: AtomicUsize::new(0),
        frames,
        in_kinds,
        out_kinds,
        bufs,
        out_ready,
        ports: Mutex::new(Ports::default()),
        scratch: UnsafeCell::new(vec![0.0; frames * ni.max(2)]),
        acc: UnsafeCell::new(vec![0.0; frames * no]),
        alive: AtomicBool::new(true),
        reset: AtomicBool::new(false),
        users: AtomicUsize::new(0),
        calls: AtomicU64::new(0),
        next_id: AtomicU64::new(1),
        gone: Mutex::new(String::new()),
    });
    CB.store(Arc::as_ptr(&sh) as *mut Shared, Ordering::Release);
    let e = (vt.start)(drv);
    if !ok(e) {
        clear_if_current(&CB, Arc::as_ptr(&sh) as *mut Shared);
        let _ = (vt.dispose_buffers)(drv);
        return Err(format!("The {} driver won't play ({})", d.name, why(e)));
    }
    guard.1 = true;
    Ok((drv, sh))
}

fn host_thread(d: Driver, tx: mpsc::Sender<Result<Arc<Shared>, String>>) {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let (drv, sh) = match load(&d) {
            Ok(x) => x,
            Err(e) => {
                let _ = tx.send(Err(e));
                CoUninitialize();
                return;
            }
        };
        applog::info(
            "routing",
            format!("ASIO: {} running, {} in, {} out, {} Hz, {} frames a block", sh.driver, sh.n_in, sh.n_out, sh.rate(), sh.frames),
        );
        let _ = tx.send(Ok(sh.clone()));
        let mut idle_since: Option<Instant> = None;
        let mut last_calls = u64::MAX;
        let mut last_move = Instant::now();
        let reason = loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_millis(20));
            let now = Instant::now();
            let calls = sh.calls.load(Ordering::Relaxed);
            if calls != last_calls {
                last_calls = calls;
                last_move = now;
            }
            if sh.reset.load(Ordering::Acquire) {
                break "The ASIO driver asked to restart".to_string();
            }
            if now.duration_since(last_move) > STALL {
                break format!("{} stopped sending sound. Is the sound router running?", sh.driver);
            }
            if sh.users.load(Ordering::Acquire) == 0 {
                if idle_since.get_or_insert(now).elapsed() > LINGER {
                    break String::new();
                }
            } else {
                idle_since = None;
            }
        };
        if let Ok(mut g) = sh.gone.lock() {
            *g = if reason.is_empty() { "The ASIO driver closed".into() } else { reason.clone() };
        }
        sh.alive.store(false, Ordering::Release);
        {
            let mut h = HOST.lock().unwrap_or_else(|e| e.into_inner());
            if h.as_ref().map(|x| Arc::ptr_eq(x, &sh)).unwrap_or(false) {
                *h = None;
            }
        }
        // Clear our callback pointer before stopping, and only if it is
        // still ours: a replacement host may already be running by now, and
        // its pointer must survive this teardown.
        clear_if_current(&CB, Arc::as_ptr(&sh) as *mut Shared);
        let vt = &*(*drv).vtbl;
        let _ = (vt.stop)(drv);
        let _ = (vt.dispose_buffers)(drv);
        (vt.release)(drv);
        CoUninitialize();
        if reason.is_empty() {
            applog::info("routing", format!("ASIO: {} closed, nothing uses it", sh.driver));
        } else {
            applog::info("routing", format!("ASIO: {} closed: {reason}", sh.driver));
            if !sh.reset.load(Ordering::Acquire) {
                *FAILED.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), sh.driver.to_lowercase(), reason));
            }
        }
    }
}

/// The running host for `want`, started if it isn't running.
fn host(want: &str) -> Result<Arc<Shared>, String> {
    let mut g = HOST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = g.as_ref() {
        if h.alive.load(Ordering::Acquire) {
            let w = want.trim().to_lowercase();
            let n = h.driver.to_lowercase();
            if n == w || n.contains(&w) {
                return Ok(h.clone());
            }
            return Err(format!("Etcher is already using the {} driver; it can only use one ASIO driver at a time", h.driver));
        }
        *g = None;
    }
    let d = find_driver(want)?;
    if let Some((at, name, why)) = FAILED.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if *name == d.name.to_lowercase() && at.elapsed() < BACKOFF {
            return Err(why.clone());
        }
    }
    let (tx, rx) = mpsc::channel();
    let name = d.name.clone();
    std::thread::Builder::new().name("etcher-asio".into()).spawn(move || host_thread(d, tx)).map_err(|e| e.to_string())?;
    let sh = match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(r) => r?,
        Err(_) => return Err(format!("The {name} driver didn't answer")),
    };
    *g = Some(sh.clone());
    Ok(sh)
}

/// The sample rate the driver runs at, starting it if needed.
pub fn rate_of(name: &str) -> Option<u32> {
    let d = strip(name)?;
    let (driver, _) = split_channels(d);
    host(driver).ok().map(|h| h.rate())
}

/// The running driver's rate without starting anything, for the engine loop
/// to spot a rate the driver changed underneath it. None when no matching
/// driver is running.
pub fn running_rate(name: &str) -> Option<u32> {
    let d = strip(name)?;
    let (driver, _) = split_channels(d);
    let w = driver.trim().to_lowercase();
    let g = HOST.lock().ok()?;
    let h = g.as_ref()?;
    if !h.alive.load(Ordering::Acquire) {
        return None;
    }
    let n = h.driver.to_lowercase();
    (n == w || n.contains(&w)).then(|| h.rate())
}

/// Keeps the driver's lock, as a driver that is slow to load does.
#[cfg(test)]
pub(crate) fn hold_host() -> impl Drop {
    HOST.lock().unwrap_or_else(|e| e.into_inner())
}

fn ring_len(rate: u32, ch: usize) -> usize {
    (rate as usize / 2).max(4096) * ch.max(1)
}

/// Every channel the driver records, interleaved.
pub struct InPort {
    sh: Arc<Shared>,
    id: u64,
    ring: Arc<Ring>,
    /// Frames the driver hands over per block.
    pub block: usize,
    pub channels: u16,
    pub rate: u32,
    pub name: String,
}

impl InPort {
    pub fn drain(&self, out: &mut Vec<f32>) -> Result<usize, String> {
        if let Some(why) = self.sh.dead() {
            return Err(why);
        }
        Ok(self.ring.drain_into(out))
    }
}

impl Drop for InPort {
    fn drop(&mut self) {
        if let Ok(mut p) = self.sh.ports.lock() {
            p.ins.retain(|x| x.id != self.id);
        }
        self.sh.users.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn open_input(name: &str) -> Result<InPort, String> {
    let d = strip(name).ok_or_else(|| format!("\"{name}\" isn't an ASIO name"))?;
    let (driver, _) = split_channels(d);
    let sh = host(driver)?;
    if sh.n_in == 0 {
        return Err(format!("{} has no inputs", sh.driver));
    }
    let ring = Arc::new(Ring::new(ring_len(sh.rate(), sh.n_in)));
    let id = sh.next_id.fetch_add(1, Ordering::Relaxed);
    sh.users.fetch_add(1, Ordering::AcqRel);
    sh.ports.lock().map_err(|_| "The ASIO host broke".to_string())?.ins.push(Port { id, first: 0, ch: sh.n_in, ring: ring.clone() });
    Ok(InPort { block: sh.frames, channels: sh.n_in as u16, rate: sh.rate(), name: sh.driver.clone(), sh, id, ring })
}

/// One output pair (or channel) on the driver.
pub struct OutPort {
    sh: Arc<Shared>,
    id: u64,
    ring: Arc<Ring>,
    /// Frames the driver takes per block.
    pub block: usize,
    pub channels: u16,
    pub rate: u32,
    pub name: String,
}

impl OutPort {
    /// The rate the driver runs at now (`rate` is what it was at opening).
    pub fn driver_rate(&self) -> u32 {
        self.sh.rate()
    }

    /// Frames waiting to play.
    pub fn queued(&self) -> Result<u32, String> {
        if let Some(why) = self.sh.dead() {
            return Err(why);
        }
        Ok((self.ring.len() / self.channels.max(1) as usize) as u32)
    }

    /// Queue interleaved frames; returns how many frames fit.
    pub fn write(&self, data: &[f32]) -> Result<usize, String> {
        if let Some(why) = self.sh.dead() {
            return Err(why);
        }
        let ch = self.channels.max(1) as usize;
        Ok(self.ring.push(data, ch) / ch)
    }
}

impl Drop for OutPort {
    fn drop(&mut self) {
        if let Ok(mut p) = self.sh.ports.lock() {
            p.outs.retain(|x| x.id != self.id);
        }
        self.sh.n_out_ports.fetch_sub(1, Ordering::AcqRel);
        self.sh.users.fetch_sub(1, Ordering::AcqRel);
    }
}

/// True when an open output already covers any of these channels. Two
/// outputs on one channel sum into a doubled, hard-clipped signal, so the
/// second open is refused instead (the engine dedups by canonical name
/// first; this is the backstop for spellings it missed).
fn overlaps(first: usize, ch: usize, outs: &[Port]) -> bool {
    outs.iter().any(|p| first < p.first + p.ch && p.first < first + ch)
}

pub fn open_output(name: &str) -> Result<OutPort, String> {
    let d = strip(name).ok_or_else(|| format!("\"{name}\" isn't an ASIO name"))?;
    let (driver, chans) = split_channels(d);
    let (first, ch) = chans.unwrap_or((0, 2));
    let sh = host(driver)?;
    if first + ch > sh.n_out {
        return Err(format!("{} has {} outputs, so there is no {}", sh.driver, sh.n_out, label(first, ch)));
    }
    let ring = Arc::new(Ring::new(ring_len(sh.rate(), ch)));
    let id = sh.next_id.fetch_add(1, Ordering::Relaxed);
    {
        let mut p = sh.ports.lock().map_err(|_| "The ASIO host broke".to_string())?;
        if overlaps(first, ch, &p.outs) {
            return Err(format!("{} {} is already playing through another output", sh.driver, label(first, ch)));
        }
        sh.users.fetch_add(1, Ordering::AcqRel);
        sh.n_out_ports.fetch_add(1, Ordering::AcqRel);
        p.outs.push(Port { id, first, ch, ring: ring.clone() });
    }
    Ok(OutPort { block: sh.frames, channels: ch as u16, rate: sh.rate(), name: format!("{} {}", sh.driver, label(first, ch)), sh, id, ring })
}

fn label(first: usize, ch: usize) -> String {
    if ch == 1 {
        format!("{}", first + 1)
    } else {
        format!("{}/{}", first + 1, first + ch)
    }
}

/// What the running driver offers, for the device lists: (name, inputs, outputs, rate).
pub fn running() -> Option<(String, usize, usize, u32)> {
    let g = HOST.lock().ok()?;
    let h = g.as_ref()?;
    h.alive.load(Ordering::Acquire).then(|| (h.driver.clone(), h.n_in, h.n_out, h.rate()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_names() {
        assert_eq!(strip("asio:VB-Matrix VASIO-32"), Some("VB-Matrix VASIO-32"));
        assert_eq!(strip("ASIO: VB-Matrix VASIO-32 3/4"), Some("VB-Matrix VASIO-32 3/4"));
        assert_eq!(strip("Main/Virtual 1 L/R (2- Quantum ES 2)"), None);
        assert_eq!(strip("as"), None);
        assert_eq!(split_channels("VB-Matrix VASIO-32 3/4"), ("VB-Matrix VASIO-32", Some((2, 2))));
        assert_eq!(split_channels("VB-Matrix VASIO-32 11/12"), ("VB-Matrix VASIO-32", Some((10, 2))));
        assert_eq!(split_channels("VB-Matrix VASIO-32 5"), ("VB-Matrix VASIO-32", Some((4, 1))));
        assert_eq!(split_channels("VB-Matrix VASIO-32"), ("VB-Matrix VASIO-32", None));
        assert_eq!(split_channels("VB-Matrix VASIO-32 3/5"), ("VB-Matrix VASIO-32 3/5", None));
        assert_eq!(label(2, 2), "3/4");
        assert_eq!(label(4, 1), "5");
    }

    #[test]
    fn reads_guids() {
        let g = parse_guid("{BE7D38D5-59F2-4D04-AB78-4698AAC37919}").unwrap();
        assert_eq!(g, GUID::from_values(0xBE7D38D5, 0x59F2, 0x4D04, [0xAB, 0x78, 0x46, 0x98, 0xAA, 0xC3, 0x79, 0x19]));
        assert!(parse_guid("not a guid").is_none());
    }

    #[test]
    fn ring_keeps_frames_whole() {
        let r = Ring::new(10);
        assert_eq!(r.push(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 2), 6);
        // Only 4 slots left: two frames of 2 fit, a third doesn't.
        assert_eq!(r.push(&[7.0, 8.0, 9.0, 10.0, 11.0, 12.0], 2), 4);
        assert_eq!(r.len(), 10);
        let mut out = [0f32; 4];
        assert_eq!(r.pop(&mut out), 4);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0]);
        // Wraps around the end.
        assert_eq!(r.push(&[13.0, 14.0, 15.0, 16.0], 2), 4);
        let mut all = Vec::new();
        assert_eq!(r.drain_into(&mut all), 10);
        assert_eq!(all, vec![5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 13.0, 14.0, 15.0, 16.0]);
        assert_eq!(r.len(), 0);
    }

    #[test]
    fn ring_odd_channel_counts_stay_aligned() {
        let r = Ring::new(12 * 3);
        let block: Vec<f32> = (0..12 * 2).map(|x| x as f32).collect();
        assert_eq!(r.push(&block, 12), 24);
        assert_eq!(r.push(&block, 12), 12);
        assert_eq!(r.space(), 0);
    }

    #[test]
    fn samples_round_trip() {
        unsafe {
            for kind in [T_I16, T_I24, T_I32, T_F32, T_F64, T_I32_16, T_I32_18, T_I32_20, T_I32_24] {
                let mut buf = [0u8; 64];
                for (i, v) in [0.5f32, -0.25, 0.0, 1.0].iter().enumerate() {
                    put(buf.as_mut_ptr(), kind, i, *v);
                    let back = get(buf.as_ptr(), kind, i);
                    assert!((back - v).abs() < 1e-3, "kind {kind}: {v} came back as {back}");
                }
                put(buf.as_mut_ptr(), kind, 0, 4.0);
                let over = get(buf.as_ptr(), kind, 0);
                if matches!(kind, T_F32 | T_F64) {
                    // Float kinds pass hot samples through; the driver saturates.
                    assert!((over - 4.0).abs() < 1e-3, "kind {kind}: {over}");
                } else {
                    assert!(over <= 1.0 && over > 0.9, "kind {kind}: {over}");
                }
                put(buf.as_mut_ptr(), kind, 1, f32::NAN);
                assert_eq!(get(buf.as_ptr(), kind, 1), 0.0, "kind {kind}");
                put(buf.as_mut_ptr(), kind, 2, f32::INFINITY);
                assert_eq!(get(buf.as_ptr(), kind, 2), 0.0, "kind {kind}");
            }
        }
    }

    #[test]
    fn put_value_clamps_only_integers() {
        assert_eq!(put_value(T_F32, 4.0), 4.0);
        assert_eq!(put_value(T_F64, -4.0), -4.0);
        assert_eq!(put_value(T_I16, 4.0), 1.0);
        assert_eq!(put_value(T_I32_24, -4.0), -1.0);
        assert_eq!(put_value(T_F32, f32::NAN), 0.0);
        assert_eq!(put_value(T_I16, f32::NAN), 0.0);
    }

    #[test]
    fn cb_clear_only_clears_its_own_pointer() {
        let mut a = 1i32;
        let mut b = 2i32;
        let slot = AtomicPtr::new(&mut a as *mut i32);
        // Not mine: the replacement host's pointer survives.
        assert!(!clear_if_current(&slot, &mut b as *mut i32));
        assert_eq!(slot.load(Ordering::Relaxed), &mut a as *mut i32);
        // Mine: cleared.
        assert!(clear_if_current(&slot, &mut a as *mut i32));
        assert!(slot.load(Ordering::Relaxed).is_null());
        // Clearing again is a harmless no-op.
        assert!(!clear_if_current(&slot, &mut a as *mut i32));
    }

    #[test]
    fn rate_plans_and_pref_clamps() {
        assert_eq!(plan_rate(48_000.0, 0), None);
        assert_eq!(plan_rate(0.0, 0), Some(48_000));
        assert_eq!(plan_rate(48_000.0, 48_000), None);
        assert_eq!(plan_rate(48_000.0, 44_100), Some(44_100));
        assert_eq!(plan_rate(44_100.4, 44_100), None);
        assert_eq!(clamp_pref(256, 64, 1024), 256);
        assert_eq!(clamp_pref(32, 64, 1024), 64);
        assert_eq!(clamp_pref(2048, 64, 1024), 1024);
        assert_eq!(clamp_pref(256, 0, 0), 256);
    }

    #[test]
    fn wanted_rate_sanitises() {
        set_wanted_rate(0);
        assert_eq!(wanted_rate(), 0);
        set_wanted_rate(44_100);
        assert_eq!(wanted_rate(), 44_100);
        set_wanted_rate(10);
        assert_eq!(wanted_rate(), 8_000);
        set_wanted_rate(0);
    }

    #[test]
    fn canonical_outputs_match() {
        assert_eq!(canonical_output("asio:VB-Matrix VASIO-32"), canonical_output("asio:VB-Matrix VASIO-32 1/2"));
        assert_eq!(canonical_output("asio:VB-Matrix VASIO-32 5").as_deref(), Some("asio:VB-Matrix VASIO-32 5"));
        assert_eq!(canonical_output("Speakers").is_none(), true);
    }

    #[test]
    fn overlapping_outputs_are_refused() {
        let port = |first, ch| Port { id: 1, first, ch, ring: Arc::new(Ring::new(4)) };
        let outs = vec![port(0, 2), port(4, 1)];
        assert!(overlaps(0, 2, &outs)); // same pair, another spelling
        assert!(overlaps(0, 1, &outs)); // half of an open pair
        assert!(overlaps(4, 1, &outs));
        assert!(!overlaps(2, 2, &outs));
        assert!(!overlaps(5, 2, &outs));
    }

    #[test]
    fn locked_ports_count_the_dropped_block() {
        let sh = Arc::new(Shared {
            driver: "test".into(),
            drv: null_mut(),
            n_in: 0,
            n_out: 0,
            rate: AtomicU32::new(48_000),
            n_out_ports: AtomicUsize::new(1),
            frames: 4,
            in_kinds: Vec::new(),
            out_kinds: Vec::new(),
            bufs: Vec::new(),
            out_ready: false,
            ports: Mutex::new(Ports::default()),
            scratch: UnsafeCell::new(vec![0.0; 8]),
            acc: UnsafeCell::new(Vec::new()),
            alive: AtomicBool::new(true),
            reset: AtomicBool::new(false),
            users: AtomicUsize::new(0),
            calls: AtomicU64::new(0),
            next_id: AtomicU64::new(1),
            gone: Mutex::new(String::new()),
        });
        let (u0, d0) = (underruns(), dropped_blocks());
        {
            let _held = sh.ports.lock().unwrap();
            unsafe { process(&sh, 0) };
        }
        assert_eq!(dropped_blocks() - d0, 1);
        assert_eq!(underruns() - u0, 1);
    }

    #[test]
    fn short_guid_segments_are_refused() {
        assert!(parse_guid("{BE7D38D5-59F-4D04-AB78-4698AAC37919}").is_none());
        assert!(parse_guid("{BE7D38D5-59F2-4D0-AB78-4698AAC37919}").is_none());
    }
}
