//! The sound path between the device host and the engine: one named shared-memory ring per device.
//!
//! Float32, 48 kHz, interleaved. One side writes and one side reads, and neither ever waits: no locks, no
//! allocation and no system calls after opening. The engine reads a playback device ([`open_reader`]) and
//! writes a recording device ([`open_writer`]).
//!
//! Neither side resamples. The device host speeds its USB clock up or down by a few parts per million so the
//! ring keeps a small safety margin, which leaves every sample exactly as Windows or the engine wrote it.

use crate::Kind;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::*};
use windows::core::{Error, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, E_INVALIDARG, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualQuery, FILE_MAP_READ, FILE_MAP_WRITE,
    MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};

pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// Frames a ring holds (341 ms), far more than it ever keeps.
pub const CAPACITY: usize = 1 << 14;
const MAGIC: u32 = 0x4744_5445; // "ETDG"
const VERSION: u32 = 1;
const HEADER: usize = 256;
const BYTES: usize = HEADER + CAPACITY * CHANNELS * 4;

/// Safety margin limits, in frames: 2 ms to 100 ms.
pub const MARGIN_MIN: u32 = 96;
pub const MARGIN_MAX: u32 = 4_800;
/// More than this above the wanted level means the reader stood still: jump forward rather than run late.
const STALLED: usize = 9_600;
/// How often the reader checks for a level it can lower during silence (half a second).
const TRIM_FRAMES: u64 = 24_000;
/// How often the margin is fitted to the deepest dip seen (ten minutes).
const FIT_FRAMES: u64 = 600 * RATE as u64;

#[repr(C)]
struct Header {
    magic: AtomicU32,
    version: AtomicU32,
    capacity: AtomicU32,
    channels: AtomicU32,
    rate: AtomicU32,
    header_bytes: AtomicU32,
    _pad0: [u32; 10],
    // offset 64: written by the writing side only
    write: AtomicU64,
    /// Goes up each time a stream starts, so a stop is not mistaken for running dry.
    epoch: AtomicU32,
    streaming: AtomicU32,
    /// The largest block written lately, in frames.
    burst: AtomicU32,
    writer_beat: AtomicU32,
    dropped: AtomicU64,
    /// When the last block was written, in nanoseconds of the system's performance counter.
    wrote_at: AtomicU64,
    _pad1: [u32; 6],
    // offset 128: written by the reading side only, except `slack`, which the device host also resets
    read: AtomicU64,
    margin: AtomicU32,
    primed: AtomicU32,
    reader_beat: AtomicU32,
    slack: AtomicI32,
    underruns: AtomicU64,
    skips: AtomicU64,
}

/// What a ring reports about itself.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counters {
    /// Times the reader ran dry in the middle of a stream.
    pub underruns: u64,
    /// Times the reader jumped forward after standing still.
    pub skips: u64,
    /// Frames the writer threw away because nobody read them in time.
    pub dropped: u64,
    pub margin: u32,
    pub fill: u32,
    pub writer_beat: u32,
    pub reader_beat: u32,
    pub primed: bool,
}

enum Memory {
    Shared(HANDLE),
    #[cfg(test)]
    Private(#[allow(dead_code)] Box<[u64]>),
}

/// A mapped ring. Everything in it can be written by another process, so positions are checked on every use
/// and the shape is only ever taken from the constants above.
pub struct Ring {
    base: *mut u8,
    memory: Memory,
}

// Every access to the mapping goes through atomics.
unsafe impl Send for Ring {}
unsafe impl Sync for Ring {}

/// The shared memory's name for a device.
pub fn name(id: &str, kind: Kind) -> String {
    format!("Local\\EtcherRing-v{VERSION}-{}", crate::serial(id, kind))
}

impl Ring {
    /// Device host side: makes the ring, or takes up the one a running engine still holds open.
    pub fn create(id: &str, kind: Kind) -> Result<Ring> {
        // The host runs as administrator and the engine does not: let the signed-in user (OW is the owner,
        // IU anyone at this desktop) and a normal-integrity process in.
        let sddl = HSTRING::from("D:(A;;GA;;;SY)(A;;GA;;;OW)(A;;GRGW;;;IU)S:(ML;;NW;;;ME)");
        unsafe {
            let mut sd = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut sd, None)?;
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: false.into(),
            };
            let handle = CreateFileMappingW(INVALID_HANDLE_VALUE, Some(&sa), PAGE_READWRITE, 0, BYTES as u32, &HSTRING::from(name(id, kind)));
            LocalFree(HLOCAL(sd.0));
            let ring = Ring::map(handle?)?;
            if !ring.valid() {
                ring.format();
            }
            Ok(ring)
        }
    }

    /// Engine side: opens the ring of a device the host has made.
    pub fn open(id: &str, kind: Kind) -> Result<Ring> {
        let name = HSTRING::from(name(id, kind));
        let ring = Ring::map(unsafe { OpenFileMappingW((FILE_MAP_READ | FILE_MAP_WRITE).0, false, PCWSTR(name.as_ptr())) }?)?;
        if ring.valid() { Ok(ring) } else { Err(Error::new(E_INVALIDARG, "the ring has another layout")) }
    }

    fn map(handle: HANDLE) -> Result<Ring> {
        unsafe {
            let view = MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, 0);
            if view.Value.is_null() {
                let error = Error::from_win32();
                let _ = CloseHandle(handle);
                return Err(error);
            }
            let ring = Ring { base: view.Value.cast(), memory: Memory::Shared(handle) };
            // an object of this name made by something else could be smaller than the ring
            let mut info = MEMORY_BASIC_INFORMATION::default();
            VirtualQuery(Some(ring.base.cast()), &mut info, std::mem::size_of_val(&info));
            if info.RegionSize < BYTES {
                return Err(Error::new(E_INVALIDARG, "the ring is too small"));
            }
            Ok(ring)
        }
    }

    #[cfg(test)]
    fn private() -> std::sync::Arc<Ring> {
        let mut words = vec![0u64; BYTES / 8].into_boxed_slice();
        let ring = Ring { base: words.as_mut_ptr().cast(), memory: Memory::Private(words) };
        ring.format();
        std::sync::Arc::new(ring)
    }

    fn head(&self) -> &Header {
        unsafe { &*(self.base as *const Header) }
    }

    fn sample(&self, frame: u64, channel: usize) -> &AtomicU32 {
        let at = (frame as usize & (CAPACITY - 1)) * CHANNELS + channel;
        unsafe { &*(self.base.add(HEADER) as *const AtomicU32).add(at) }
    }

    fn valid(&self) -> bool {
        let h = self.head();
        h.magic.load(Acquire) == MAGIC
            && h.version.load(Relaxed) == VERSION
            && h.capacity.load(Relaxed) == CAPACITY as u32
            && h.channels.load(Relaxed) == CHANNELS as u32
            && h.rate.load(Relaxed) == RATE
            && h.header_bytes.load(Relaxed) == HEADER as u32
    }

    fn format(&self) {
        let h = self.head();
        h.version.store(VERSION, Relaxed);
        h.capacity.store(CAPACITY as u32, Relaxed);
        h.channels.store(CHANNELS as u32, Relaxed);
        h.rate.store(RATE, Relaxed);
        h.header_bytes.store(HEADER as u32, Relaxed);
        h.margin.store(MARGIN_MIN, Relaxed);
        h.slack.store(i32::MAX, Relaxed);
        h.magic.store(MAGIC, Release);
    }

    pub fn counters(&self) -> Counters {
        let h = self.head();
        Counters {
            underruns: h.underruns.load(Relaxed),
            skips: h.skips.load(Relaxed),
            dropped: h.dropped.load(Relaxed),
            margin: h.margin.load(Relaxed),
            fill: h.write.load(Relaxed).wrapping_sub(h.read.load(Relaxed)).min(CAPACITY as u64) as u32,
            writer_beat: h.writer_beat.load(Relaxed),
            reader_beat: h.reader_beat.load(Relaxed),
            primed: h.primed.load(Relaxed) != 0,
        }
    }

    /// The smallest [slack](Reader::slack) since this was last asked, if the stream is running.
    pub(crate) fn take_slack(&self) -> Option<i32> {
        let slack = self.head().slack.swap(i32::MAX, Relaxed);
        (slack != i32::MAX && self.head().primed.load(Relaxed) != 0).then_some(slack)
    }
}

/// Nanoseconds of the system's performance counter, the same in every process.
fn now() -> u64 {
    static FREQUENCY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let (mut ticks, frequency) = (0, FREQUENCY.get_or_init(|| {
        let mut f = 0;
        unsafe { let _ = QueryPerformanceFrequency(&mut f); }
        f.max(1) as u64
    }));
    unsafe { let _ = QueryPerformanceCounter(&mut ticks); }
    (ticks as u128 * 1_000_000_000 / *frequency as u128) as u64
}

impl Drop for Ring {
    fn drop(&mut self) {
        #[allow(irrefutable_let_patterns)]
        if let Memory::Shared(handle) = self.memory {
            unsafe {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.base.cast() });
                let _ = CloseHandle(handle);
            }
        }
    }
}

/// Opens a playback device's ring to read what programs play into it.
pub fn open_reader(id: &str) -> Result<Reader> {
    Ok(Reader::new(std::sync::Arc::new(Ring::open(id, Kind::Playback)?)))
}

/// Opens a recording device's ring to write what programs record from it.
pub fn open_writer(id: &str) -> Result<Writer> {
    let mut writer = Writer::new(std::sync::Arc::new(Ring::open(id, Kind::Recording)?));
    writer.start();
    Ok(writer)
}

/// Blocks written closer together than this count as one.
const CLUMP_NS: u64 = 1_000_000;
/// A stream's first blocks fill the queue all at once and say nothing about its usual rhythm.
const START_NS: u64 = 5_000_000;

/// The writing side. Only one may exist per ring.
pub struct Writer {
    ring: std::sync::Arc<Ring>,
    write: u64,
    started: Option<u64>,
    clump: u32,
    clump_at: u64,
    largest: u32,
    window: u32,
    /// The stream this writer began, so it never ends one a newer writer has begun.
    epoch: u32,
}

impl Writer {
    pub fn new(ring: std::sync::Arc<Ring>) -> Writer {
        let write = ring.head().write.load(Relaxed);
        let epoch = ring.head().epoch.load(Relaxed);
        Writer { ring, write, started: None, clump: 0, clump_at: 0, largest: 0, window: 0, epoch }
    }

    /// A stream begins. Call before the first block after [`Writer::stop`].
    pub fn start(&mut self) {
        self.started = None;
        self.epoch = self.ring.head().epoch.fetch_add(1, Relaxed).wrapping_add(1);
        self.ring.head().streaming.store(1, Release);
    }

    /// The stream ended on purpose: the reader plays out what is left and goes quiet.
    pub fn stop(&mut self) {
        if self.ring.head().epoch.load(Relaxed) == self.epoch {
            self.ring.head().streaming.store(0, Release);
        }
    }

    /// Writes interleaved frames; what does not fit is dropped. Returns the frames written.
    pub fn write(&mut self, samples: &[f32]) -> usize {
        self.write_at(samples, now())
    }

    fn write_at(&mut self, samples: &[f32], now: u64) -> usize {
        let ring = self.ring.clone();
        let h = ring.head();
        let frames = samples.len() / CHANNELS;
        let fill = self.write.wrapping_sub(h.read.load(Acquire));
        let n = frames.min((CAPACITY as u64).saturating_sub(fill) as usize);
        for (i, frame) in samples.chunks_exact(CHANNELS).take(n).enumerate() {
            for (c, s) in frame.iter().enumerate() {
                ring.sample(self.write.wrapping_add(i as u64), c).store(s.to_bits(), Relaxed);
            }
        }
        if n < frames {
            h.dropped.fetch_add((frames - n) as u64, Relaxed);
        }
        self.measure(frames as u32, now);
        self.write = self.write.wrapping_add(n as u64);
        h.wrote_at.store(now, Relaxed);
        h.write.store(self.write, Release);
        h.writer_beat.fetch_add(1, Relaxed);
        n
    }

    /// Keeps `burst` at the largest clump of the last second or so.
    fn measure(&mut self, frames: u32, now: u64) {
        let burst = &self.ring.head().burst;
        if now.saturating_sub(*self.started.get_or_insert(now)) < START_NS {
            burst.fetch_max(frames, Relaxed);
            return;
        }
        if now.saturating_sub(self.clump_at) > CLUMP_NS {
            (self.clump, self.clump_at) = (0, now);
        }
        self.clump = self.clump.saturating_add(frames);
        self.largest = self.largest.max(self.clump);
        self.window = self.window.saturating_add(frames);
        if self.window >= RATE {
            burst.store(self.largest, Relaxed);
            (self.largest, self.window) = (0, 0);
        } else {
            burst.fetch_max(self.largest, Relaxed);
        }
    }

    pub fn ring(&self) -> &std::sync::Arc<Ring> {
        &self.ring
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The reading side. Only one may exist per ring.
pub struct Reader {
    ring: std::sync::Arc<Ring>,
    read: u64,
    primed: bool,
    /// The stream that ran dry, until it is known whether it ended or fell behind.
    dry: Option<u32>,
    margin: u32,
    /// Least slack in the current half second, and frames of level that can go during silence.
    low: i32,
    low_frames: u64,
    excess: usize,
    /// Least slack since the margin was last fitted.
    deepest: i32,
    fit_frames: u64,
}

impl Reader {
    pub fn new(ring: std::sync::Arc<Ring>) -> Reader {
        let h = ring.head();
        // whatever is waiting is old
        let read = h.write.load(Acquire);
        h.read.store(read, Release);
        h.primed.store(0, Relaxed);
        let margin = h.margin.load(Relaxed).clamp(MARGIN_MIN, MARGIN_MAX);
        h.margin.store(margin, Relaxed);
        Reader { ring, read, primed: false, dry: None, margin, low: i32::MAX, low_frames: 0, excess: 0, deepest: i32::MAX, fit_frames: 0 }
    }

    /// Fills `out` with interleaved frames, silence where there are none. True if any of it is sound from the
    /// other side.
    pub fn read(&mut self, out: &mut [f32]) -> bool {
        self.fill(out) > 0
    }

    /// Like [`Reader::read`], but says how many frames at the start of `out` came from the other side.
    pub fn fill(&mut self, out: &mut [f32]) -> usize {
        self.fill_at(out, now())
    }

    #[cfg(test)]
    fn read_at(&mut self, out: &mut [f32], now: u64) -> bool {
        self.fill_at(out, now) > 0
    }

    fn fill_at(&mut self, out: &mut [f32], now: u64) -> usize {
        let ring = self.ring.clone();
        let h = ring.head();
        h.reader_beat.fetch_add(1, Relaxed);
        let need = out.len() / CHANNELS;
        let streaming = h.streaming.load(Acquire) != 0;
        let epoch = h.epoch.load(Relaxed);
        let write = h.write.load(Acquire);
        let wrote_at = h.wrote_at.load(Relaxed);
        let waiting = write.wrapping_sub(self.read);
        let mut fill = waiting as usize;
        if waiting > CAPACITY as u64 {
            // the other side started over
            (self.read, fill) = (write, 0);
        }
        let burst = (h.burst.load(Relaxed) as usize).min(CAPACITY / 4);
        let level = (need + burst + self.margin as usize).min(CAPACITY - burst);

        if !self.primed {
            if fill > 0 && self.dry.take() == Some(epoch) {
                h.underruns.fetch_add(1, Relaxed);
                self.set_margin(self.margin + (self.margin / 2).max(MARGIN_MIN));
            }
            if fill == 0 || (streaming && fill < level) {
                h.read.store(self.read, Release);
                out.fill(0.0);
                return 0;
            }
            self.set_primed(true);
            (self.low, self.low_frames, self.excess) = (i32::MAX, 0, 0);
        }

        if fill > level + STALLED {
            self.read = self.read.wrapping_add((fill - level) as u64);
            fill = level;
            h.skips.fetch_add(1, Relaxed);
        }
        if self.excess > 0 && fill > need {
            self.trim(&mut fill, need);
        }

        let n = need.min(fill);
        for (i, frame) in out.chunks_exact_mut(CHANNELS).take(n).enumerate() {
            for (c, s) in frame.iter_mut().enumerate() {
                *s = f32::from_bits(ring.sample(self.read.wrapping_add(i as u64), c).load(Relaxed));
            }
        }
        out[n * CHANNELS..].fill(0.0);
        self.read = self.read.wrapping_add(n as u64);
        h.read.store(self.read, Release);

        if n < need {
            self.dry = Some(epoch);
            self.set_primed(false);
        } else if streaming {
            self.watch(slack(fill - need, burst, now.saturating_sub(wrote_at)), need as u64);
        }
        n
    }

    /// Lowers a level that is higher than needed, but only by leaving out frames of exact silence.
    fn trim(&mut self, fill: &mut usize, need: usize) {
        let room = self.excess.min(*fill - need);
        let quiet = (0..room)
            .take_while(|&i| (0..CHANNELS).all(|c| self.ring.sample(self.read.wrapping_add(i as u64), c).load(Relaxed) << 1 == 0))
            .count();
        self.read = self.read.wrapping_add(quiet as u64);
        *fill -= quiet;
        self.excess -= quiet;
    }

    fn watch(&mut self, slack: i32, frames: u64) {
        self.ring.head().slack.fetch_min(slack, Relaxed);
        self.low = self.low.min(slack);
        self.deepest = self.deepest.min(slack);
        self.low_frames += frames;
        self.fit_frames += frames;
        let margin = self.margin as i32;
        if self.low_frames >= TRIM_FRAMES {
            self.excess = (self.low - margin - MARGIN_MIN as i32 / 2).max(0) as usize;
            (self.low, self.low_frames) = (i32::MAX, 0);
        }
        if self.fit_frames >= FIT_FRAMES {
            // step down slowly while less than half of it was used, so a rare hiccup is not forgotten at once
            if (margin - self.deepest) * 2 < margin {
                self.set_margin(self.margin - self.margin / 20);
            }
            (self.deepest, self.fit_frames) = (i32::MAX, 0);
        }
    }

    fn set_margin(&mut self, margin: u32) {
        self.margin = margin.clamp(MARGIN_MIN, MARGIN_MAX);
        self.ring.head().margin.store(self.margin, Relaxed);
    }

    fn set_primed(&mut self, primed: bool) {
        self.primed = primed;
        self.ring.head().primed.store(primed as u32, Relaxed);
    }

    pub fn ring(&self) -> &std::sync::Arc<Ring> {
        &self.ring
    }
}

/// Frames to spare if the next block came at the last moment it still counts as on time. The raw fill jumps by
/// a whole block whenever a read moves from just before a write to just after it; this does not, so the clock
/// can be steered by it.
fn slack(left: usize, burst: usize, since_write_ns: u64) -> i32 {
    let on_the_way = (since_write_ns.min(1_000_000_000) * RATE as u64 / 1_000_000_000) as usize;
    left as i32 + on_the_way.min(burst) as i32 - burst as i32
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.set_primed(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steer::Steering;

    const MS: u64 = 1_000_000;

    fn block(from: usize, frames: usize) -> Vec<f32> {
        (from..from + frames).flat_map(|n| [n as f32 + 1.0, -(n as f32) - 1.0]).collect()
    }

    fn pair() -> (std::sync::Arc<Ring>, Writer, Reader) {
        let ring = Ring::private();
        let mut w = Writer::new(ring.clone());
        w.start();
        (ring.clone(), w, Reader::new(ring))
    }

    #[test]
    fn layout_is_what_the_readme_says() {
        assert_eq!(std::mem::offset_of!(Header, write), 64);
        assert_eq!(std::mem::offset_of!(Header, dropped), 88);
        assert_eq!(std::mem::offset_of!(Header, wrote_at), 96);
        assert_eq!(std::mem::offset_of!(Header, read), 128);
        assert!(std::mem::size_of::<Header>() <= HEADER);
    }

    #[test]
    fn sound_comes_out_exactly_and_in_order() {
        let (ring, mut w, mut r) = pair();
        let (mut sent, mut got) = (0, vec![]);
        for turn in 0..2000 {
            if turn % 2 == 0 {
                w.write_at(&block(sent, 480), turn * 5 * MS);
                sent += 480;
            }
            let mut out = vec![9.0; 240 * CHANNELS];
            if r.read_at(&mut out, turn * 5 * MS + MS) {
                got.extend(out);
            } else {
                assert!(out.iter().all(|&s| s == 0.0));
            }
        }
        assert!(got.len() > 1900 * 240 * CHANNELS);
        assert_eq!(got, block(0, got.len() / CHANNELS));
        assert_eq!(ring.counters().underruns, 0);
    }

    #[test]
    fn falling_behind_counts_once_and_grows_the_margin() {
        let (ring, mut w, mut r) = pair();
        for n in 0..3 {
            w.write_at(&block(n * 480, 480), n as u64 * 10 * MS);
        }
        let mut out = vec![0.0; 480 * CHANNELS];
        for n in 0..6 {
            r.read_at(&mut out, (30 + n * 10) * MS);
        }
        assert_eq!(ring.counters().underruns, 0, "it may simply have ended");
        w.write_at(&block(0, 480), 100 * MS);
        r.read_at(&mut out, 101 * MS);
        r.read_at(&mut out, 111 * MS);
        let c = ring.counters();
        assert_eq!((c.underruns, c.margin), (1, 2 * MARGIN_MIN));
    }

    #[test]
    fn a_stopped_stream_is_not_an_underrun_and_plays_out() {
        let (ring, mut w, mut r) = pair();
        let mut out = vec![0.0; 480 * CHANNELS];
        for n in 0..3 {
            w.start();
            w.write_at(&block(0, 100), n * 100 * MS);
            assert!(!r.read_at(&mut out, (n * 100 + 1) * MS), "waits while more may come");
            w.stop();
            assert!(r.read_at(&mut out, (n * 100 + 11) * MS), "a short sound still plays");
            assert_eq!(out[..200], block(0, 100)[..]);
            assert!(!r.read_at(&mut out, (n * 100 + 21) * MS));
        }
        assert_eq!(ring.counters().underruns, 0);
    }

    #[test]
    fn the_last_block_says_how_much_of_it_is_sound() {
        let (_, mut w, mut r) = pair();
        w.write_at(&block(0, 700), 0);
        w.stop();
        let mut out = vec![9.0; 480 * CHANNELS];
        assert_eq!([1, 11, 21].map(|t| r.fill_at(&mut out, t * MS)), [480, 220, 0]);
    }

    #[test]
    fn an_old_writer_does_not_end_the_next_ones_stream() {
        let (ring, old, _r) = pair();
        let mut new = Writer::new(ring.clone());
        new.start();
        drop(old);
        assert_eq!(ring.head().streaming.load(Relaxed), 1);
        new.stop();
        assert_eq!(ring.head().streaming.load(Relaxed), 0);
    }

    #[test]
    fn a_level_too_high_only_drops_silence() {
        let (ring, mut w, mut r) = pair();
        for n in 0..8 {
            w.write_at(&block(n * 480, 480), n as u64 * 10 * MS);
        }
        let mut out = vec![0.0; 480 * CHANNELS];
        let (mut t, mut sent, mut got) = (80 * MS, 8 * 480, vec![]);
        for _ in 0..200 {
            r.read_at(&mut out, t + MS);
            got.extend_from_slice(&out);
            w.write_at(&block(sent, 480), t);
            (sent, t) = (sent + 480, t + 10 * MS);
        }
        assert_eq!(got, block(0, got.len() / CHANNELS), "loud: nothing left out");
        let high = ring.counters().fill;
        for _ in 0..200 {
            r.read_at(&mut out, t + MS);
            w.write_at(&vec![0.0; 480 * CHANNELS], t);
            t += 10 * MS;
        }
        assert!(ring.counters().fill < high - 1000, "quiet: the level came down");
        assert_eq!((ring.counters().underruns, ring.counters().skips), (0, 0));
    }

    #[test]
    fn a_reader_that_stood_still_jumps_forward_once() {
        let (ring, mut w, mut r) = pair();
        for n in 0..30 {
            w.write_at(&block(n * 480, 480), n as u64 * 10 * MS);
        }
        let mut out = vec![0.0; 480 * CHANNELS];
        r.read_at(&mut out, 300 * MS);
        r.read_at(&mut out, 310 * MS);
        let c = ring.counters();
        assert_eq!((c.skips, c.underruns), (1, 0));
        assert!(c.fill < 1100);
    }

    #[test]
    fn nonsense_from_the_other_process_is_survived() {
        let (ring, mut w, mut r) = pair();
        let mut out = vec![0.0; 480 * CHANNELS];
        for bad in [u64::MAX, 1 << 40, 7] {
            ring.head().write.store(bad, Relaxed);
            ring.head().wrote_at.store(bad, Relaxed);
            ring.head().burst.store(u32::MAX, Relaxed);
            r.read(&mut out);
            ring.head().read.store(bad ^ 0xffff_ffff, Relaxed);
            w.write(&block(0, 480));
        }
    }

    /// Two clocks that disagree, blocks of different sizes and late threads: after settling, the steered clock
    /// must hold the ring without running dry and without piling up.
    fn drift(host_writes: bool, host_block: usize, engine_block: usize, engine_ppm: f64) {
        let (ring, mut w, mut r) = pair();
        let mut steering = Steering::new(host_writes);
        let (mut host_t, mut engine_t, mut steer_t, mut ppm) = (0.0, 3.3e6, 5e8, 0.0);
        let mut seed = 1u32;
        let mut late = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            // up to 1 ms late
            (seed >> 16) as f64 / 65_536.0 * 1e6
        };
        let mut settled = None;
        let mut levels = vec![];
        const SECONDS: f64 = 1200.0;
        while host_t < SECONDS * 1e9 {
            let host = host_t <= engine_t;
            let (t, frames) = if host { (host_t + late(), host_block) } else { (engine_t + late(), engine_block) };
            if host == host_writes {
                w.write_at(&vec![0.5; frames * CHANNELS], t as u64);
            } else {
                r.read_at(&mut vec![0.0; frames * CHANNELS], t as u64);
            }
            let speed = 1.0 + if host { ppm } else { engine_ppm } * 1e-6;
            *(if host { &mut host_t } else { &mut engine_t }) += frames as f64 / 48_000.0 * 1e9 / speed;
            if t > steer_t {
                steer_t += 5e8;
                ppm = steering.step(ring.take_slack(), ring.counters().margin, 0.5);
                if t > 300e9 {
                    settled.get_or_insert(ring.counters().underruns);
                    levels.push(ring.counters().fill as usize);
                }
            }
        }
        let c = ring.counters();
        let what = format!("host writes {host_writes}, {host_block}/{engine_block} at {engine_ppm} ppm: {c:?}, host at {ppm:.0} ppm");
        assert_eq!(c.underruns, settled.unwrap(), "{what}");
        assert!(c.underruns <= 3 && c.skips == 0, "{what}");
        assert!((ppm - engine_ppm).abs() < 60.0, "{what}");
        assert!(*levels.iter().max().unwrap() <= host_block + engine_block + c.margin as usize + 200, "{what}");
    }

    fn drifts(host_writes: bool) {
        for (host, engine) in [(480, 480), (48, 480), (480, 128), (480, 441)] {
            for ppm in [-120.0, 0.0, 120.0] {
                drift(host_writes, host, engine, ppm);
            }
        }
    }

    // two tests, so they run side by side
    #[test]
    fn steering_holds_a_playback_level_against_drift() {
        drifts(true);
    }

    #[test]
    fn steering_holds_a_recording_level_against_drift() {
        drifts(false);
    }

    #[test]
    fn two_threads_agree() {
        let (ring, mut w, mut r) = pair();
        const TOTAL: usize = 400_000;
        let sender = std::thread::spawn(move || {
            let mut sent = 0;
            while sent < TOTAL {
                sent += w.write(&block(sent, 128));
                std::thread::yield_now();
            }
        });
        // a reader this eager runs dry or jumps; what it does get must still be whole and in order
        let (mut last, mut out) = (0.0, vec![0.0; 128 * CHANNELS]);
        while !(sender.is_finished() && ring.counters().fill == 0) {
            r.read(&mut out);
            for f in out.chunks(2).filter(|f| f[0] != 0.0) {
                assert!(f[0] > last && f[1] == -f[0], "{f:?} after {last}");
                last = f[0];
            }
        }
        sender.join().unwrap();
        assert!(last > TOTAL as f32 / 2.0);
    }

    #[test]
    fn a_named_ring_is_shared() {
        let id = format!("test-{}", std::process::id());
        assert!(open_reader(&id).is_err());
        let host = std::sync::Arc::new(Ring::create(&id, Kind::Playback).unwrap());
        let mut r = open_reader(&id).unwrap();
        let mut w = Writer::new(host);
        w.start();
        w.write(&block(0, 100));
        w.stop();
        let mut out = vec![0.0; 100 * CHANNELS];
        assert!(r.read(&mut out));
        assert_eq!(out, block(0, 100));
    }

    #[test]
    fn an_open_ring_outlives_the_host() {
        let id = format!("test-again-{}", std::process::id());
        let first = Ring::create(&id, Kind::Playback).unwrap();
        let mut r = open_reader(&id).unwrap();
        drop(first);
        let mut w = Writer::new(std::sync::Arc::new(Ring::create(&id, Kind::Playback).unwrap()));
        w.start();
        w.write(&block(0, 100));
        w.stop();
        let mut out = vec![0.0; 100 * CHANNELS];
        assert!(r.read(&mut out));
        assert_eq!(out, block(0, 100));
    }
}
