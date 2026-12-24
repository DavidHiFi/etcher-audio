//! The engine bench: a made-up set the shape of a big live one (7 tracks,
//! 6 returns, a master, 95 steps, 59 of them stand-in plug-ins) mixed with no
//! sound device at all. `cargo test --release --lib bench_ -- --ignored
//! --nocapture --test-threads=1` prints one JSON line per bench.
//! `ETCHER_BENCH_OUT` names a file for the rendered sound, so two versions of
//! the engine can be compared sample by sample.

use super::*;
use crate::fx::effects::Effect;
use crate::fx::{ChainCfg, EffectCfg, FxFile};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

// ------------------------------------------------- memory asked for while mixing

/// Counts what flagged threads ask the allocator for; every other thread and
/// test runs exactly as before.
struct Counting;

thread_local! {
    static COUNT_HERE: Cell<bool> = const { Cell::new(false) };
}
static ALLOCS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// How often a stand-in plug-in was told its settings, on this thread.
    static TOLD: Cell<u32> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if COUNT_HERE.try_with(Cell::get).unwrap_or(false) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if COUNT_HERE.try_with(Cell::get).unwrap_or(false) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        System.realloc(p, l, n)
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// How many times `f` asked for memory on this thread.
pub(super) fn allocs_in(f: impl FnOnce()) -> u64 {
    let was = ALLOCS.load(Ordering::Relaxed);
    COUNT_HERE.with(|c| c.set(true));
    f();
    COUNT_HERE.with(|c| c.set(false));
    ALLOCS.load(Ordering::Relaxed) - was
}

// ------------------------------------------------------------ stand-in parts

/// A playing device that takes a while to open and may drop out:
/// "test-slow:<open ms>" or "test-slow:<open ms>:<seconds it lives>".
pub(super) struct TestPort {
    opened: Instant,
    lives: Option<Duration>,
    written: AtomicU64,
}

impl TestPort {
    pub(super) fn open(want: &str) -> Option<Result<(String, Ren), String>> {
        let mut parts = want.strip_prefix("test-slow:")?.split(':');
        let ms = parts.next()?.parse().ok()?;
        let lives = parts.next().and_then(|s| s.parse().ok()).map(Duration::from_secs_f32);
        std::thread::sleep(Duration::from_millis(ms));
        Some(Ok((want.to_string(), Ren::Test(TestPort { opened: Instant::now(), lives, written: AtomicU64::new(0) }))))
    }

    pub(super) fn queued(&self) -> Result<u32, String> {
        let t = self.opened.elapsed();
        if self.lives.is_some_and(|l| t > l) {
            return Err("the test device was unplugged".into());
        }
        let played = (t.as_secs_f64() * 48_000.0) as u64;
        Ok(self.written.load(Ordering::Relaxed).saturating_sub(played) as u32)
    }

    pub(super) fn write(&self, data: &[f32]) -> Result<usize, String> {
        self.queued()?;
        // An empty device has played silence meanwhile.
        let played = (self.opened.elapsed().as_secs_f64() * 48_000.0) as u64;
        let at = self.written.load(Ordering::Relaxed).max(played);
        self.written.store(at + data.len() as u64 / 2, Ordering::Relaxed);
        Ok(data.len() / 2)
    }
}

/// A stand-in plug-in ("test-plug" by name): takes its saved state like a real
/// one, costs about as much as a mid-weight one and rings for about a second.
pub(crate) struct TestPlug {
    line: Vec<f32>,
    at: usize,
    low: [f32; 2],
    state: u64,
}

impl TestPlug {
    pub(crate) fn new() -> Self {
        TestPlug { line: vec![1e-30; 256 * 1024], at: 0, low: [0.0; 2], state: 0 }
    }
}

impl Effect for TestPlug {
    fn set(&mut self, _p: &[f32]) {}
    fn configure(&mut self, e: &EffectCfg, _path: &[usize]) {
        TOLD.with(|t| t.set(t.get() + 1));
        self.state = e.state.bytes().chain(e.ctrl.bytes()).fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    }
    fn process(&mut self, buf: &mut [f32]) {
        let hold = 9_600; // 100 ms
        for fr in buf.chunks_exact_mut(2) {
            for c in 0..2 {
                let old = self.line[(self.at + self.line.len() - hold + c) % self.line.len()];
                let mut x = fr[c] * 0.7 + old * 0.4;
                for k in 0..24 {
                    x = (x * 1.01 + k as f32 * 1e-9).clamp(-1.5, 1.5) * 0.99;
                }
                self.low[c] += (x - self.low[c]) * 0.5;
                let y = self.low[c];
                let w = (self.at + c) % self.line.len();
                self.line[w] = if y.abs() < 1e-9 { 0.0 } else { y };
                fr[c] = y;
            }
            self.at = (self.at + 2) % self.line.len();
        }
    }
}

// ---------------------------------------------------------------- the made-up set

fn plug(id: usize, on: bool) -> EffectCfg {
    let mut e = EffectCfg::new("plugin", on, "", &[]);
    e.name = "test-plug".into();
    e.uid = format!("{:032X}", 0xE7C4_0000u32 as u128 + id as u128);
    // About what a live set keeps for each plug-in.
    e.state = "AAEC".repeat(1500);
    e
}

/// 7 tracks, 6 returns and a master with 95 steps between them.
pub(super) fn big_set() -> (Session, FxFile) {
    let kinds = ["equaliser", "tube-compressor", "delay", "limiter", "width", "gate"];
    let mut f = crate::fx::seed();
    let mut plugs = 0;
    for strip in 0..14 {
        let mut effects = Vec::new();
        for k in 0..if strip < 11 { 7 } else { 6 } {
            let at = strip * 7 + k;
            if (k + strip) % 5 < 2 || plugs >= 59 {
                effects.push(EffectCfg::new(kinds[at % kinds.len()], at % 4 != 0, "", &[]));
            } else {
                effects.push(plug(plugs, plugs % 6 == 0));
                plugs += 1;
            }
        }
        f.chains.push(ChainCfg { name: format!("S{strip}"), about: String::new(), effects });
    }
    let track = |i: usize| -> Track {
        let mut t: Track = serde_json::from_value(serde_json::json!({
            "id": format!("t{i}"), "name": format!("Track {i}"),
            "from": {"device": format!("in{i}")},
        }))
        .unwrap();
        t.effects = format!("S{i}");
        t.volume = 0.5;
        for r in 0..6 {
            if (i + r) % 3 == 0 {
                t.sends.insert(format!("r{r}"), Send { level: 0.4, pre: false, off: false });
            }
        }
        t
    };
    let mut s = Session { tracks: (0..7).map(track).collect(), ..Session::default() };
    s.returns = (0..6)
        .map(|i| {
            let mut r: Return = serde_json::from_value(serde_json::json!({"id": format!("r{i}"), "name": format!("Return {i}")})).unwrap();
            r.effects = format!("S{}", 7 + i);
            r
        })
        .collect();
    s.master.effects = "S13".into();
    s.master.to = "Phones".into();
    (s, f)
}

/// Turn one built-in step's setting, as a hand on a knob would.
fn turn_a_knob(bank: &Bank, k: usize) {
    bank.update(|f| {
        let c = f.chains.iter_mut().find(|c| c.name == "S2").unwrap();
        let e = c.effects.iter_mut().find(|e| e.kind == "equaliser" || e.kind == "delay" || e.kind == "width" || e.kind == "limiter").unwrap();
        let id = crate::fx::catalogue::find(&e.kind).unwrap().params[0].id;
        let p = &crate::fx::catalogue::find(&e.kind).unwrap().params[0];
        e.params.insert(id.into(), p.clamp(p.def * (1.0 + 0.001 * (k % 7) as f32)));
        Ok(())
    })
    .unwrap();
}

// ------------------------------------------------------------------- figures

#[repr(C)]
#[derive(Default)]
struct Mem {
    cb: u32,
    faults: u32,
    sizes: [usize; 9],
}

extern "system" {
    fn K32GetProcessMemoryInfo(p: isize, m: *mut Mem, cb: u32) -> i32;
    fn GetProcessTimes(p: isize, a: *mut u64, b: *mut u64, k: *mut u64, u: *mut u64) -> i32;
}

/// Private memory in MB and processor time so far in seconds.
fn usage() -> (f64, f64) {
    let me = -1isize;
    let mut m = Mem { cb: std::mem::size_of::<Mem>() as u32, ..Mem::default() };
    let (mut a, mut b, mut k, mut u) = (0, 0, 0, 0);
    unsafe {
        K32GetProcessMemoryInfo(me, &mut m, m.cb);
        GetProcessTimes(me, &mut a, &mut b, &mut k, &mut u);
    }
    (m.sizes[8] as f64 / 1e6, (k + u) as f64 / 1e7)
}

fn at(sorted: &[f32], q: f64) -> f32 {
    sorted[((sorted.len() - 1) as f64 * q).round() as usize]
}

/// Passes seen by `run_until` while a bench runs: when each began and how long it took.
static PASSES: Mutex<Option<Vec<(Instant, f32)>>> = Mutex::new(None);

pub(super) fn pass(began: Instant) {
    if let Ok(mut p) = PASSES.try_lock() {
        if let Some(p) = p.as_mut() {
            p.push((began, began.elapsed().as_secs_f32() * 1000.0));
        }
    }
}

/// Two minutes of the set, mixed as fast as it goes, with a knob turned four
/// times a second. Sound for 40 s, silence for 60 s, then sound again.
#[test]
#[ignore = "a bench"]
fn bench_mix() {
    crate::fx::flush_denormals();
    let (s, f) = big_set();
    let bank = Bank::new(f, None);
    let mut m = Mixer::new(48_000);
    m.set_workers(pool::default_workers());
    m.budget = Some(Duration::from_secs(10));
    let n = 256;
    let secs = 120;
    let blocks = secs * 48_000 / n;
    let mut raws = vec![vec![0f32; n * 2]; 7];
    let mut render: Vec<f32> = Vec::with_capacity(blocks * n * 2);
    let mut took: Vec<f32> = Vec::with_capacity(blocks);
    let (mut allocs, mut quiet_cpu) = (0, 0.0);
    let (_, cpu0) = usage();
    for k in 0..blocks {
        let t = k * n / 48_000;
        let loud = !(40..100).contains(&t);
        for (i, r) in raws.iter_mut().enumerate() {
            for (j, x) in r.iter_mut().enumerate() {
                *x = if loud && i < 3 { (((k * n + j / 2) as f32 * 0.01 * (i + 1) as f32) % std::f32::consts::TAU).sin() * 0.3 } else { 0.0 };
            }
        }
        if k % 47 == 46 {
            turn_a_knob(&bank, k);
        }
        let mut src = |t: &Track| Some(Block { raw: &raws[t.id[1..].parse::<usize>().unwrap()], ch: 2, mic: false });
        let mut out = |_: &str, b: &[f32]| render.extend_from_slice(b);
        let mut rec = |_: &str, _: &[f32]| {};
        let c = if t == 80 { usage().1 } else { 0.0 };
        let began = Instant::now();
        allocs += allocs_in(|| m.tick(&s, n, &bank, &mut src, &mut out, &mut rec));
        took.push(began.elapsed().as_secs_f32() * 1000.0);
        if t == 80 {
            quiet_cpu += usage().1 - c;
        }
    }
    let (mb, cpu1) = usage();
    took.sort_by(f32::total_cmp);
    if let Ok(p) = std::env::var("ETCHER_BENCH_OUT") {
        std::fs::write(p, render.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    }
    println!(
        "{}",
        serde_json::json!({"bench": "mix", "blocks": blocks, "p50_ms": at(&took, 0.5), "p999_ms": at(&took, 0.999), "worst_ms": at(&took, 1.0),
            "over_block": took.iter().filter(|t| **t > 5.333).count(), "cpu_s_per_min": (cpu1 - cpu0) / (secs as f64 / 60.0), "cpu_s_in_quiet_second": quiet_cpu,
            "allocs_per_pass": allocs as f64 / blocks as f64, "private_mb": mb})
    );
}

/// The real loop in real time for a minute, no devices but two made-up ones
/// that drop out and take 400 ms to open, a knob turned four times a second
/// (saved to disk) and the session changed twice a second.
#[test]
#[ignore = "a bench"]
fn bench_loop() {
    let secs = std::env::var("ETCHER_BENCH_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(60u64);
    let (mut s, f) = big_set();
    s.master.to = String::new();
    s.returns[0].to = "device:test-slow:400:4".into();
    s.returns[1].to = "device:test-slow:150:6".into();
    for t in s.tracks.iter_mut() {
        t.from = None;
    }
    let dir = std::env::temp_dir().join(format!("etcher-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("effects.json");
    crate::fx::save(&path, &f).unwrap();
    let bank = Bank::load(path).unwrap();
    let ctl = Arc::new(Ctl::new(dir.clone()));
    *PASSES.lock().unwrap() = Some(Vec::with_capacity(200_000));
    let h = {
        let (ctl, bank, s) = (Arc::clone(&ctl), Arc::clone(&bank), s.clone());
        std::thread::spawn(move || run_until(s, &ctl, &bank))
    };
    std::thread::sleep(Duration::from_secs(2));
    let (_, cpu0) = usage();
    let began = Instant::now();
    let mut k = 0;
    while began.elapsed() < Duration::from_secs(secs) {
        turn_a_knob(&bank, k);
        if k % 2 == 0 {
            s.tracks[0].volume = 0.4 + 0.01 * (k % 10) as f32;
            *ctl.pending.lock().unwrap() = Some(s.clone());
        }
        k += 1;
        std::thread::sleep(Duration::from_millis(250));
    }
    let (mb, cpu1) = usage();
    let real = began.elapsed().as_secs_f64();
    let ports: Vec<String> = ctl.live.lock().unwrap().ports.iter().map(|p| format!("{} {}", p.name, p.state)).collect();
    ctl.stop.store(true, Ordering::SeqCst);
    h.join().unwrap().unwrap();
    let passes = PASSES.lock().unwrap().take().unwrap();
    let passes: Vec<_> = passes.into_iter().filter(|(t, _)| *t >= began).collect();
    let _ = std::fs::remove_dir_all(&dir);
    // Late: the next pass began more than one block and 2 ms after the last.
    let late = passes.windows(2).filter(|w| w[1].0.duration_since(w[0].0).as_secs_f32() * 1000.0 > 5.333 + LATE_START_MS).count();
    let mut took: Vec<f32> = passes.iter().map(|p| p.1).collect();
    took.sort_by(f32::total_cmp);
    println!(
        "{}",
        serde_json::json!({"bench": "loop", "passes": took.len(), "p50_ms": at(&took, 0.5), "p999_ms": at(&took, 0.999), "worst_ms": at(&took, 1.0),
            "late_starts_per_min": late as f64 * 60.0 / real, "cpu_pct_core": (cpu1 - cpu0) / real * 100.0, "private_mb": mb, "ports": ports})
    );
}

// --------------------------------------------------------- the loop never waits

/// One run of the real loop at a time: `PASSES` is shared.
static ONE_LOOP: Mutex<()> = Mutex::new(());

/// Run the real loop on `s` for `ms` with `busy` alongside, and give back the
/// longest gap between two passes in ms and the status at the end.
fn longest_gap(s: Session, ms: u64, busy: impl FnOnce(&Ctl)) -> (f32, Live) {
    let _one = ONE_LOOP.lock().unwrap_or_else(|e| e.into_inner());
    let ctl = Arc::new(Ctl::new(std::env::temp_dir()));
    let bank = Bank::new(crate::fx::seed(), None);
    *PASSES.lock().unwrap() = Some(Vec::with_capacity(20_000));
    let h = {
        let (ctl, bank) = (Arc::clone(&ctl), Arc::clone(&bank));
        std::thread::spawn(move || run_until(s, &ctl, &bank))
    };
    let began = Instant::now();
    busy(&ctl);
    std::thread::sleep(Duration::from_millis(ms).saturating_sub(began.elapsed()));
    let live = ctl.live.lock().unwrap().clone();
    ctl.stop.store(true, Ordering::SeqCst);
    h.join().unwrap().unwrap();
    let p = PASSES.lock().unwrap().take().unwrap();
    let gap = p.windows(2).map(|w| w[1].0.duration_since(w[0].0).as_secs_f32() * 1000.0).fold(0.0, f32::max);
    (gap.max(p.iter().map(|p| p.1).fold(0.0, f32::max)), live)
}

#[test]
fn a_slow_device_never_holds_the_mix() {
    let mut s = big_set().0;
    s.master.to = String::new();
    s.returns[0].to = "device:test-slow:700".into();
    let (gap, live) = longest_gap(s, 1500, |_| {});
    assert!(live.ports.iter().any(|p| p.name.contains("test-slow") && p.state == "live"), "it opened in the end");
    assert!(gap < 350.0, "the mix stood still for {gap} ms");
}

#[test]
fn a_busy_asio_driver_never_holds_the_mix() {
    let mut s = big_set().0;
    s.master.to = "asio:No Such Interface".into();
    let (gap, _) = longest_gap(s, 1200, |_| {
        std::thread::sleep(Duration::from_millis(200));
        let _busy = asio::hold_host();
        std::thread::sleep(Duration::from_millis(700));
    });
    assert!(gap < 350.0, "the mix stood still for {gap} ms");
}

#[test]
fn an_edit_touches_only_its_own_chain() {
    let (_, f) = big_set();
    let bank = Bank::new(f, None);
    let mut c = crate::fx::Chain::new("S8", 48_000, 2); // one of its plug-ins is on, so it loads at once
    c.sync(&bank);
    let was = TOLD.with(Cell::get);
    assert!(was > 0, "the first sync builds the chain");
    turn_a_knob(&bank, 1); // in S2
    c.sync(&bank);
    assert_eq!(TOLD.with(Cell::get), was, "an edit to S2 re-sent every plug-in in S8 its settings");
    bank.update(|f| {
        f.chains.iter_mut().find(|c| c.name == "S8").unwrap().effects.swap(0, 1);
        Ok(())
    })
    .unwrap();
    c.sync(&bank);
    assert!(TOLD.with(Cell::get) > was, "its own edits still land");
}

/// A program's sound goes into a track's own device, through the real loop, and out of a return's own device.
#[test]
fn sound_crosses_the_real_loop_between_two_own_devices_untouched() {
    use etcher_devhost::{ring, Kind};
    const BLOCK: usize = 480;
    const STEP: f32 = 1.0 / (1 << 22) as f32;
    let (from, to) = (format!("loop in {}", std::process::id()), format!("loop out {}", std::process::id()));
    let mut w = ring::Writer::new(Arc::new(ring::Ring::create(&from, Kind::Playback).unwrap()));
    let mut r = ring::Reader::new(Arc::new(ring::Ring::create(&to, Kind::Recording).unwrap()));
    let s: Session = serde_json::from_value(serde_json::json!({
        "tracks": [{"id": "t", "name": "Desktop", "from": {"device": format!("etcher:{from}:from")}, "to": "none", "sends": {"r": {"level": 1.0, "pre": true}}}],
        "returns": [{"id": "r", "name": "Stream", "to": format!("device:etcher:{to}:to")}],
        "master": {"to": ""},
    }))
    .unwrap();
    let mut heard: Vec<f32> = Vec::with_capacity(48_000 * 10);
    let (_, live) = longest_gap(s, 4500, |_| {
        w.start();
        let began = Instant::now();
        let (mut sent, mut block) = (0u32, vec![0.0f32; BLOCK * 2]);
        for turn in 1..=400u32 {
            for f in block.chunks_exact_mut(2) {
                sent += 1;
                f.fill(sent as f32 * STEP);
            }
            w.write(&block);
            r.read(&mut block);
            heard.extend(block.iter().step_by(2));
            std::thread::sleep((Duration::from_millis(10) * turn).saturating_sub(began.elapsed()));
        }
        w.stop();
    });
    assert_eq!(live.ports.iter().filter(|p| p.state == "live").count(), 2, "both ends are open");
    let sound: Vec<f32> = heard.iter().map(|x| x / STEP).filter(|x| *x != 0.0).collect();
    assert!(sound.len() > 48_000 * 2, "only {} of 192000 frames came through", sound.len());
    // The first moments may fade in. After that every frame is one that was sent, and they follow each other
    // but for a hiccup of a busy machine.
    let sound = &sound[4_800..];
    let changed = sound.iter().filter(|x| x.fract() != 0.0).count();
    let jumps = sound.windows(2).filter(|w| w[1] != w[0] + 1.0).count();
    assert!(changed < sound.len() / 100 && jumps < sound.len() / 100, "{changed} changed and {jumps} jumps in {} frames", sound.len());
}
