//! A few real-time worker threads that run the strips' effect chains side by
//! side, so one tick uses several cores instead of one.
//!
//! The mix thread hands out a batch, wakes as many workers as it needs and
//! waits up to a budget. A chain that has not started by then is skipped for
//! the block. A chain still running is left with its worker and handed back
//! as `Held`, so one stalled plugin never holds the whole mix.
//!
//! The same budget bounds the inline fallback (no free worker, pool off, or
//! a batch from another thread): the deadline is checked before each job
//! and the rest are skipped. A chain already running cannot be preempted,
//! so one job can still overrun. A panicking chain is caught, its block is
//! silenced and the slot still resolves, so a panic cannot strand a worker
//! or leave `left` short for every later batch.

use crate::fx;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::Arc;
use std::thread::{self, Thread, ThreadId};
use std::time::{Duration, Instant};

/// Most chains in one batch; a bigger batch runs on the mix thread.
const CAP: usize = 64;

/// Batch generations live in the top bits of the ticket and `left` words:
/// 40 bits is about 43 years of batches at 800 a second before wrapping.
const GEN_MASK: u64 = (1 << 40) - 1;

/// How long dropping the pool waits for workers that can still exit (idle
/// ones, or one finishing its chain) before detaching the rest. A worker
/// stuck in a plugin is never joined: that would hang the drop.
const DROP_GRACE: Duration = Duration::from_millis(100);

// Slot states, kept in the low byte beside the batch number.
const FREE: u64 = 0;
const READY: u64 = 1;
const RUNNING: u64 = 2;
const DONE: u64 = 3;
const SKIPPED: u64 = 4;
/// Still running when the mix moved on.
const ABANDONED: u64 = 5;
/// An abandoned chain whose worker has let go of it.
const LATE: u64 = 6;

fn pack(gen: u64, code: u64) -> u64 {
    ((gen & 0x00ff_ffff_ffff_ffff) << 8) | code
}

static ENABLED: AtomicBool = AtomicBool::new(true);

/// The parallel_mix setting. Off runs every chain on the mix thread.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Relaxed)
}

/// Workers to start: leave two cores for the mix thread and the rest of the
/// PC, never more than six.
pub fn default_workers() -> usize {
    let cores = thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    cores.saturating_sub(2).clamp(1, 6)
}

/// One chain to run on one block.
#[derive(Clone, Copy)]
pub struct Job {
    pub chain: *mut fx::Chain,
    pub buf: *mut f32,
    pub len: usize,
    pub bypass: bool,
    /// The caller's own index for the strip.
    pub tag: usize,
    /// Usual time in ms; heavier jobs go out first.
    pub cost: f32,
}

// SAFETY: a Job is only followed during the tick that made it (see Shared).
unsafe impl Send for Job {}

/// Which slot a stuck job is in.
#[derive(Clone, Copy, Debug)]
pub struct Ticket {
    slot: usize,
    gen: u64,
}

#[derive(Clone, Copy, Debug)]
pub enum Fate {
    /// Ran in this many ms.
    Done(f32),
    /// Never started in time; its buffer is untouched.
    Skipped,
    /// A worker is still on it. The chain and the buffer belong to that
    /// worker until `Pool::hold` hands them back.
    Stuck(Ticket),
}

struct Slot {
    state: AtomicU64,
    took_us: AtomicU32,
    job: UnsafeCell<Job>,
}

struct Worker {
    thread: Thread,
    busy: AtomicBool,
    /// Set just before the worker loop returns; the pool drop joins only
    /// workers that reached this, so joining can never block for long.
    done: AtomicBool,
}

/// What the mix thread and the workers share.
///
/// The one rule that makes the raw pointers safe: a slot's job, and the chain
/// and buffer it points at, are touched only by whoever owns the slot's
/// state. The mix thread writes a job only into a FREE, DONE or SKIPPED slot
/// and publishes it with a Release store of READY. A worker reads it only
/// after its own READY to RUNNING swap (Acquire) for that exact batch, so a
/// stale worker can never pick up a newer job. The worker gives the chain
/// back with DONE, or with LATE when the mix thread had already marked it
/// ABANDONED; until then the mix thread keeps its hands off both.
struct Shared {
    slots: Vec<Slot>,
    /// Job index -> slot index for the current batch, written by the owner
    /// before the ticket store publishes it. Compact dispatch: workers
    /// claim 0..count and never spin on slots a stuck job is holding.
    assign: Vec<AtomicU32>,
    /// gen(40) | count(8) | next(16): workers take the next job index.
    ticket: AtomicU64,
    /// gen(40) | jobs left(24): the last worker wakes the mix thread.
    left: AtomicU64,
    workers: Vec<Worker>,
    owner: Thread,
    stop: AtomicBool,
}

unsafe impl Sync for Shared {}
unsafe impl Send for Shared {}

pub struct Pool {
    shared: Arc<Shared>,
    owner: ThreadId,
    gen: u64,
    picked: Vec<usize>,
    /// Kept so the drop can reap workers that exited; parallel to
    /// `shared.workers`. A handle still `Some` at drop is a worker that
    /// never finished and is detached by dropping it.
    handles: Vec<Option<thread::JoinHandle<()>>>,
}

impl Pool {
    /// Start `n` workers. The thread that calls this is the one that runs
    /// batches; any other thread runs them inline.
    pub fn new(n: usize) -> Pool {
        let n = n.clamp(1, 32);
        let slots = (0..CAP)
            .map(|_| Slot {
                state: AtomicU64::new(FREE),
                took_us: AtomicU32::new(0),
                job: UnsafeCell::new(Job { chain: std::ptr::null_mut(), buf: std::ptr::null_mut(), len: 0, bypass: false, tag: 0, cost: 0.0 }),
            })
            .collect();
        // Each worker waits for the shared part, which needs every handle first.
        let mut workers = Vec::with_capacity(n);
        let mut handles = Vec::with_capacity(n);
        let mut gates = Vec::with_capacity(n);
        for w in 0..n {
            let (gtx, grx) = std::sync::mpsc::channel::<Arc<Shared>>();
            gates.push(gtx);
            let h = thread::Builder::new()
                .name(format!("etcher-mix-{w}"))
                .spawn(move || {
                    if let Ok(sh) = grx.recv() {
                        work(sh, w)
                    }
                })
                .expect("start a mix worker");
            workers.push(Worker { thread: h.thread().clone(), busy: AtomicBool::new(false), done: AtomicBool::new(false) });
            handles.push(Some(h));
        }
        let shared = Arc::new(Shared {
            slots,
            assign: (0..CAP).map(|_| AtomicU32::new(0)).collect(),
            ticket: AtomicU64::new(0),
            left: AtomicU64::new(0),
            workers,
            owner: thread::current(),
            stop: AtomicBool::new(false),
        });
        for g in gates {
            let _ = g.send(shared.clone());
        }
        Pool { shared, owner: thread::current().id(), gen: 0, picked: Vec::with_capacity(CAP), handles }
    }

    pub fn workers(&self) -> usize {
        self.shared.workers.len()
    }

    /// Run every job, on the workers when it can, and say how each went in
    /// `fates`, in job order. Gives up on the workers after `budget`.
    pub fn run(&mut self, jobs: &[Job], fates: &mut Vec<Fate>, budget: Duration) {
        let sh = &*self.shared;
        let free = sh.workers.iter().filter(|w| !w.busy.load(Acquire)).count();
        if jobs.is_empty() || !enabled() || thread::current().id() != self.owner {
            return inline(jobs, fates, budget);
        }
        if free == 0 {
            // Every worker is still on an earlier block (a stuck chain holds
            // one). Running the batch here too would pile the mix thread
            // under the very overload that made the workers busy, so the
            // whole batch is skipped this block instead.
            fates.clear();
            fates.resize(jobs.len(), Fate::Skipped);
            return;
        }
        self.picked.clear();
        for (i, s) in sh.slots.iter().enumerate() {
            if self.picked.len() == jobs.len() {
                break;
            }
            if matches!(s.state.load(Acquire) & 0xff, FREE | DONE | SKIPPED) {
                self.picked.push(i);
            }
        }
        if self.picked.is_empty() {
            // Every slot is held by a stuck chain: skip the batch outright
            // rather than piling it onto this thread (see free == 0 above).
            fates.clear();
            fates.resize(jobs.len(), Fate::Skipped);
            return;
        }
        // Dispatch only what has a slot. Workers claim job indices
        // 0..run_n through `assign`, so sparse free slots cost no wasted
        // claims; jobs past the picked ones are Skipped below, never run
        // unbounded on this thread.
        let run_n = self.picked.len();
        self.gen = self.gen.wrapping_add(1) & GEN_MASK;
        let g = self.gen;
        for ((k, &i), job) in self.picked.iter().enumerate().zip(jobs.iter()) {
            // SAFETY: the slot is free, so no worker reads it (see Shared).
            unsafe { *sh.slots[i].job.get() = *job };
            sh.assign[k].store(i as u32, Relaxed);
            sh.slots[i].state.store(pack(g, READY), Release);
        }
        sh.left.store(g << 24 | run_n as u64, Release);
        sh.ticket.store(g << 24 | (run_n as u64) << 16, Release);
        let mut woke = 0;
        for w in &sh.workers {
            if woke == run_n {
                break;
            }
            if !w.busy.load(Acquire) {
                w.thread.unpark();
                woke += 1;
            }
        }

        // Spin a moment for short batches, then sleep until woken or out of
        // time. The clock is sampled every 32 spins, not every one, so a
        // spurious wakeup cannot turn this wait into a QPC hammer.
        let start = Instant::now();
        let deadline = start + budget;
        let mut spins = 0u32;
        while sh.left.load(Acquire) & 0x00ff_ffff != 0 {
            spins = spins.wrapping_add(1);
            if spins % 32 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            if now - start < Duration::from_micros(50) {
                std::hint::spin_loop();
            } else {
                thread::park_timeout(deadline - now);
            }
        }

        fates.clear();
        for &i in &self.picked {
            let s = &sh.slots[i];
            let fate = loop {
                let st = s.state.load(Acquire);
                let to = match st & 0xff {
                    DONE => break Fate::Done(s.took_us.load(Relaxed) as f32 / 1000.0),
                    READY => SKIPPED,
                    RUNNING => ABANDONED,
                    _ => break Fate::Skipped,
                };
                if s.state.compare_exchange(st, pack(g, to), AcqRel, Acquire).is_ok() {
                    break if to == SKIPPED { Fate::Skipped } else { Fate::Stuck(Ticket { slot: i, gen: g }) };
                }
            };
            fates.push(fate);
        }
        // Jobs that never got a slot (more jobs than free slots).
        fates.resize(jobs.len(), Fate::Skipped);
    }

    /// Take charge of a stuck job's chain and buffer until its worker is done.
    pub fn hold(&self, t: Ticket, chain: Box<fx::Chain>, buf: Vec<f32>) -> Held {
        let mut buf = std::mem::ManuallyDrop::new(buf);
        Held {
            shared: self.shared.clone(),
            slot: t.slot,
            gen: t.gen,
            chain: Box::into_raw(chain),
            buf: (buf.as_mut_ptr(), buf.len(), buf.capacity()),
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let sh = &self.shared;
        sh.stop.store(true, Release);
        for w in &sh.workers {
            w.thread.unpark();
        }
        // Reap workers that can exit within the grace (idle, or finishing
        // their chain). A worker still stuck in a plugin has no `done`
        // flag, so its handle is dropped and the thread detached instead
        // of hanging the drop forever; it keeps its `Arc<Shared>`, still
        // finishes the slot as LATE, and a `Held` can still take the chain
        // back after the pool is gone.
        let deadline = Instant::now() + DROP_GRACE;
        while Instant::now() < deadline && sh.workers.iter().any(|w| !w.done.load(Acquire)) {
            thread::sleep(Duration::from_millis(1));
        }
        let done: Vec<bool> = sh.workers.iter().map(|w| w.done.load(Acquire)).collect();
        for (h, &finished) in self.handles.iter_mut().zip(&done) {
            if finished {
                if let Some(h) = h.take() {
                    let _ = h.join();
                }
            }
        }
    }
}

/// A chain left with a stuck worker, and the buffer it was writing.
pub struct Held {
    shared: Arc<Shared>,
    slot: usize,
    gen: u64,
    chain: *mut fx::Chain,
    buf: (*mut f32, usize, usize),
}

// SAFETY: Held owns the chain and buffer; the worker only borrows them until LATE.
unsafe impl Send for Held {}

impl Held {
    /// The chain and how long its block took, once the worker has let go.
    /// Gives it back only once.
    pub fn back(&mut self) -> Option<(Box<fx::Chain>, f32)> {
        let s = &self.shared.slots[self.slot];
        if self.chain.is_null() || s.state.load(Acquire) != pack(self.gen, LATE) {
            return None;
        }
        let ms = s.took_us.load(Relaxed) as f32 / 1000.0;
        // SAFETY: LATE means the worker is done with both (see Shared).
        let chain = unsafe { Box::from_raw(self.chain) };
        drop(unsafe { Vec::from_raw_parts(self.buf.0, self.buf.1, self.buf.2) });
        self.chain = std::ptr::null_mut();
        s.state.store(pack(self.gen, FREE), Release);
        Some((chain, ms))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // Still running: leave the chain and buffer to the worker for good.
        drop(self.back());
    }
}

/// Run the jobs here, in order, until `budget` is spent: no pool, the pool
/// is off, or a batch the pool cannot take. The deadline is checked before
/// each job, so a busy pool cannot run chain after chain unbounded on the
/// calling thread; jobs past it are `Skipped` with their buffers untouched
/// (the caller silences a skipped block). A single chain already running
/// past the budget still finishes: nothing here can preempt it.
pub fn inline(jobs: &[Job], fates: &mut Vec<Fate>, budget: Duration) {
    fates.clear();
    let start = Instant::now();
    for j in jobs {
        if start.elapsed() >= budget {
            fates.push(Fate::Skipped);
            continue;
        }
        let t = Instant::now();
        run_job(j);
        fates.push(Fate::Done(t.elapsed().as_secs_f32() * 1000.0));
    }
}

static PANICS: AtomicU32 = AtomicU32::new(0);

fn note_panic(tag: usize) {
    // A chain that panics does so every block until it is fixed; log the
    // first few only, and never block on the log (this runs on audio
    // threads, so `try_warn`, not the blocking `warn`).
    if PANICS.fetch_add(1, Relaxed) < 3 {
        crate::applog::try_warn("routing", format!("An effects chain panicked, so its block was silenced instead of stopping the mix (tag {tag})."));
    }
}

/// Run one chain with its panic contained. On a panic the buffer is
/// silenced and `false` is returned, so the caller still resolves the slot
/// (DONE/LATE, busy cleared, `left` decremented) and the next blocks run
/// normally. This covers Rust panics only: a hard fault inside third-party
/// plugin code cannot be caught in-process.
fn run_job(job: &Job) -> bool {
    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        #[cfg(test)]
        test_panic_inject(job.tag);
        // SAFETY: the caller made the job from a chain and buffer it owns
        // for this tick (see Shared).
        unsafe { (*job.chain).run(std::slice::from_raw_parts_mut(job.buf, job.len), job.bypass) };
    }))
    .is_ok();
    if !ok {
        // SAFETY: same contract as the run above; the chain may have left
        // the block half-written or non-finite, so silence it.
        unsafe { std::slice::from_raw_parts_mut(job.buf, job.len).fill(0.0) };
        note_panic(job.tag);
    }
    ok
}

/// Tests only: a job whose tag matches runs `run_job` into a panic, so the
/// containment path can be exercised end to end through a real pool.
/// Keyed by tag so other tests' jobs are never tripped.
#[cfg(test)]
static TEST_PANIC_TAG: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(usize::MAX);

#[cfg(test)]
fn test_panic_inject(tag: usize) {
    if tag == TEST_PANIC_TAG.load(Relaxed) {
        panic!("pool test panic (injected)");
    }
}

/// The next slot index of the current batch, if any are left.
fn claim(sh: &Shared) -> Option<(usize, u64)> {
    let mut t = sh.ticket.load(Acquire);
    loop {
        let (count, next) = ((t >> 16) & 0xff, t & 0xffff);
        if next >= count {
            return None;
        }
        match sh.ticket.compare_exchange_weak(t, t + 1, AcqRel, Acquire) {
            // `assign` was written before the ticket store that published
            // this batch (Release-Acquire), so the mapping is the current
            // one; a stale claim fails its generation CAS in `work`.
            Ok(_) => return Some((sh.assign[next as usize].load(Relaxed) as usize, t >> 24)),
            Err(v) => t = v,
        }
    }
}

fn work(sh: Arc<Shared>, w: usize) {
    use windows::core::w;
    use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW};
    let mut task = 0u32;
    let mm = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task) }.ok();
    fx::flush_denormals();
    crate::wasapi::init_com();
    let me = &sh.workers[w];
    while !sh.stop.load(Acquire) {
        let Some((i, g)) = claim(&sh) else {
            thread::park();
            continue;
        };
        let s = &sh.slots[i];
        me.busy.store(true, Release);
        if s.state.compare_exchange(pack(g, READY), pack(g, RUNNING), AcqRel, Relaxed).is_err() {
            me.busy.store(false, Release);
            continue;
        }
        // SAFETY: RUNNING for this batch makes the job ours (see Shared).
        let job = unsafe { *s.job.get() };
        let t = Instant::now();
        // Contained: a panicking chain silences its block inside `run_job`
        // and comes back here, so the DONE/LATE hand-back, `busy` clearing
        // and `left` decrement below run on every path and the worker and
        // the batch accounting survive.
        run_job(&job);
        s.took_us.store(t.elapsed().as_micros().min(u32::MAX as u128) as u32, Relaxed);
        if s.state.compare_exchange(pack(g, RUNNING), pack(g, DONE), AcqRel, Acquire).is_err() {
            s.state.store(pack(g, LATE), Release);
        }
        me.busy.store(false, Release);
        let mut l = sh.left.load(Acquire);
        while l >> 24 == g && l & 0x00ff_ffff != 0 {
            match sh.left.compare_exchange_weak(l, l - 1, AcqRel, Acquire) {
                Ok(_) => {
                    if l & 0x00ff_ffff == 1 {
                        sh.owner.unpark();
                    }
                    break;
                }
                Err(v) => l = v,
            }
        }
    }
    sh.workers[w].done.store(true, Release);
    if let Some(h) = mm {
        unsafe {
            let _ = AvRevertMmThreadCharacteristics(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx;
    use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// These tests share process-wide seams (`ENABLED`, the test-hold
    /// effect, the panic tag), so they run one at a time. The gate is the
    /// shared `HOLD_LOCK`: the session suite's stuck-chain test takes it
    /// too, because releasing its hold early would let its stuck chain
    /// finish and sound where it asserts silence.
    fn gate() -> std::sync::MutexGuard<'static, ()> {
        fx::effects::HOLD_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn bank_with(chains: &[(&str, Vec<fx::EffectCfg>)]) -> Arc<fx::Bank> {
        let mut f = fx::seed();
        for (name, effects) in chains {
            f.chains.push(fx::ChainCfg { name: (*name).into(), about: String::new(), effects: effects.clone() });
        }
        fx::Bank::new(f, None)
    }

    fn synced_chain(bank: &fx::Bank, name: &str) -> Box<fx::Chain> {
        let mut c = Box::new(fx::Chain::new(name, 48_000, 2));
        c.sync(bank);
        c
    }

    fn volume_fx() -> fx::EffectCfg {
        fx::EffectCfg::new("volume", true, "", &[("gain", -6.0)])
    }

    fn hold_fx() -> fx::EffectCfg {
        fx::EffectCfg::new("test-hold", true, "", &[])
    }

    fn job(chain: &mut fx::Chain, buf: &mut [f32], tag: usize) -> Job {
        Job { chain, buf: buf.as_mut_ptr(), len: buf.len(), bypass: false, tag, cost: 0.0 }
    }

    fn assert_all_done(fates: &[Fate]) {
        for f in fates {
            assert!(matches!(f, Fate::Done(_)), "expected Done, got {f:?}");
        }
    }

    /// While the guard lives the test-hold effect stalls, like a plugin
    /// that hangs; dropping it (even on a panic) lets the chain finish.
    struct HoldGuard;

    impl HoldGuard {
        fn on() -> Self {
            fx::effects::HOLD.store(true, Release);
            Self
        }
    }

    impl Drop for HoldGuard {
        fn drop(&mut self) {
            fx::effects::HOLD.store(false, Release);
        }
    }

    struct EnableGuard;

    impl EnableGuard {
        fn off() -> Self {
            set_enabled(false);
            Self
        }
    }

    impl Drop for EnableGuard {
        fn drop(&mut self) {
            set_enabled(true);
        }
    }

    const PANIC_TAG: usize = 900_001;

    struct PanicGuard;

    impl PanicGuard {
        fn on() -> Self {
            super::TEST_PANIC_TAG.store(PANIC_TAG, Relaxed);
            Self
        }
    }

    impl Drop for PanicGuard {
        fn drop(&mut self) {
            super::TEST_PANIC_TAG.store(usize::MAX, Relaxed);
        }
    }

    /// Poll a held chain until its worker lets go (or the coarse deadline).
    fn held_back(held: &mut Held) -> (Box<fx::Chain>, f32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(got) = held.back() {
                return got;
            }
            assert!(Instant::now() < deadline, "the held chain never came back");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn pack_keeps_the_code_and_masks_the_generation() {
        let _g = gate();
        let pool = Pool::new(0);
        assert_eq!(pool.workers(), 1, "zero workers clamps to one");
        drop(pool);
        for gen in [0u64, 1, 7, (1 << 32) + 9, GEN_MASK, u64::MAX] {
            assert_eq!(pack(gen, READY) & 0xff, READY, "gen {gen}");
            assert_eq!(pack(gen, READY) >> 8, gen & 0x00ff_ffff_ffff_ffff, "gen {gen}");
        }
        assert_eq!(pack(0, FREE), 0);
        assert_ne!(pack(3, DONE), pack(3, SKIPPED));
    }

    #[test]
    fn a_batch_completes_in_order_and_its_slots_are_reused() {
        let _g = gate();
        let bank = bank_with(&[("Vol", vec![volume_fx()])]);
        let mut chains: Vec<Box<fx::Chain>> = (0..3).map(|_| synced_chain(&bank, "Vol")).collect();
        let mut bufs: Vec<Vec<f32>> = (0..3).map(|_| vec![0.5; 2048]).collect();
        let mut pool = Pool::new(2);
        let mut fates = vec![Fate::Skipped];
        pool.run(&[], &mut fates, Duration::from_secs(5));
        assert!(fates.is_empty(), "an empty batch clears the fates");
        for round in 1..=2u64 {
            let jobs: Vec<Job> = chains.iter_mut().zip(bufs.iter_mut()).enumerate().map(|(i, (c, b))| job(c, b, i)).collect();
            pool.run(&jobs, &mut fates, Duration::from_secs(5));
            assert_all_done(&fates);
            assert_eq!(pool.gen, round, "one generation per batch");
            for b in &bufs {
                assert!(b.iter().all(|x| (0.2..=0.500_001).contains(x)), "volume only turned the block down, last {}", b[b.len() - 1]);
                assert!(*b.last().unwrap() < 0.35, "settled near -6 dB by the end, last {}", b[b.len() - 1]);
            }
            for buf in &mut bufs {
                buf.fill(0.5);
            }
        }
        for i in 0..3 {
            assert_eq!(pool.shared.slots[i].state.load(Acquire) & 0xff, DONE, "slot {i} resolved DONE and is reusable");
        }
    }

    #[test]
    fn generations_past_32_bits_and_past_the_wrap_still_complete() {
        let _g = gate();
        let bank = bank_with(&[("Pass", vec![])]);
        let mut chain = synced_chain(&bank, "Pass");
        let mut buf = vec![0.5; 512];
        let mut pool = Pool::new(2);
        for start in [(1u64 << 32) + 41, GEN_MASK] {
            pool.gen = start;
            let jobs = vec![job(&mut chain, &mut buf, 0)];
            let mut fates = Vec::new();
            pool.run(&jobs, &mut fates, Duration::from_secs(5));
            assert_all_done(&fates);
            assert_eq!(pool.gen, (start + 1) & GEN_MASK, "generation advanced from {start}");
            assert!(buf.iter().all(|x| *x == 0.5), "the pass chain leaves the block alone");
        }
    }

    #[test]
    fn a_batch_is_skipped_outright_when_every_worker_is_busy() {
        let _g = gate();
        let bank = bank_with(&[("Hang", vec![hold_fx()]), ("Pass", vec![])]);
        let mut hang = synced_chain(&bank, "Hang");
        let mut pass = synced_chain(&bank, "Pass");
        let mut pool = Pool::new(1);
        let guard = HoldGuard::on();
        let mut hang_buf = vec![0.5; 512];
        let mut fates = Vec::new();
        pool.run(&[job(&mut hang, &mut hang_buf, 0)], &mut fates, Duration::from_millis(500));
        let Fate::Stuck(ticket) = fates[0] else { panic!("the held chain should be stuck, got {fates:?}") };
        let mut held = pool.hold(ticket, hang, hang_buf);
        let mut pass_buf = vec![0.5; 512];
        let started = Instant::now();
        pool.run(&[job(&mut pass, &mut pass_buf, 1)], &mut fates, Duration::from_secs(5));
        assert!(matches!(fates[0], Fate::Skipped), "no free worker means skip the batch, got {fates:?}");
        assert!(started.elapsed() < Duration::from_secs(2), "coarse: it skipped instead of waiting out the budget");
        assert!(pass_buf.iter().all(|x| *x == 0.5), "a skipped block is untouched");
        drop(guard);
        let (chain, _) = held_back(&mut held);
        assert_eq!(chain.name, "Hang");
    }

    #[test]
    fn a_batch_bigger_than_the_free_slots_runs_what_fits_and_skips_the_rest() {
        let _g = gate();
        let bank = bank_with(&[("Hang", vec![hold_fx()]), ("Pass", vec![])]);
        let mut hang = synced_chain(&bank, "Hang");
        let mut pool = Pool::new(2);
        let guard = HoldGuard::on();
        let mut hang_buf = vec![0.5; 512];
        let mut fates = Vec::new();
        pool.run(&[job(&mut hang, &mut hang_buf, 0)], &mut fates, Duration::from_millis(500));
        let Fate::Stuck(ticket) = fates[0] else { panic!("the held chain should be stuck, got {fates:?}") };
        let mut held = pool.hold(ticket, hang, hang_buf);
        // One slot is held by the stuck job, so of 70 jobs only the other
        // 63 slots can dispatch; the rest are Skipped, never inlined late.
        let mut chains: Vec<Box<fx::Chain>> = (0..70).map(|_| synced_chain(&bank, "Pass")).collect();
        let mut bufs: Vec<Vec<f32>> = (0..70).map(|_| vec![0.5; 512]).collect();
        let jobs: Vec<Job> = chains.iter_mut().zip(bufs.iter_mut()).enumerate().map(|(i, (c, b))| job(c, b, i)).collect();
        pool.run(&jobs, &mut fates, Duration::from_secs(5));
        assert_eq!(fates.len(), 70, "one fate per job, got {}", fates.len());
        assert_all_done(&fates[..63]);
        assert!(fates[63..].iter().all(|f| matches!(f, Fate::Skipped)), "the overflow is skipped, got {:?}", &fates[63..]);
        drop(guard);
        let (chain, _) = held_back(&mut held);
        assert_eq!(chain.name, "Hang");
    }

    #[test]
    fn an_abandoned_chain_is_handed_back_and_its_slot_reused() {
        let _g = gate();
        let bank = bank_with(&[("Hang", vec![hold_fx()]), ("Pass", vec![])]);
        let mut hang = synced_chain(&bank, "Hang");
        let mut pass = synced_chain(&bank, "Pass");
        let mut pool = Pool::new(2);
        let guard = HoldGuard::on();
        let mut hang_buf = vec![0.5; 512];
        let mut pass_buf = vec![0.5; 512];
        let mut fates = Vec::new();
        let jobs = vec![job(&mut hang, &mut hang_buf, 0), job(&mut pass, &mut pass_buf, 1)];
        pool.run(&jobs, &mut fates, Duration::from_millis(500));
        let Fate::Stuck(ticket) = fates[0] else { panic!("the held chain should be stuck, got {fates:?}") };
        assert!(matches!(fates[1], Fate::Done(_)), "the other chain still ran, got {fates:?}");
        let mut held = pool.hold(ticket, hang, hang_buf);
        // The abandoned slot is not picked from; the free worker serves the next batch.
        pool.run(&[job(&mut pass, &mut pass_buf, 1)], &mut fates, Duration::from_secs(5));
        assert_all_done(&fates);
        drop(guard);
        let (mut back, ms) = held_back(&mut held);
        assert_eq!(back.name, "Hang");
        assert!(ms >= 0.0);
        assert_eq!(pool.shared.slots[ticket.slot].state.load(Acquire), pack(ticket.gen, FREE), "the slot is free again");
        // And reusable: the returned chain runs to Done in a fresh batch.
        let mut hang_buf = vec![0.5; 512];
        let jobs = vec![job(&mut back, &mut hang_buf, 0), job(&mut pass, &mut pass_buf, 1)];
        pool.run(&jobs, &mut fates, Duration::from_secs(5));
        assert_all_done(&fates);
        assert_eq!(pool.shared.slots[ticket.slot].state.load(Acquire) & 0xff, DONE);
    }

    #[test]
    fn inline_stops_at_its_budget_and_skips_the_rest() {
        let _g = gate();
        let bank = bank_with(&[("Hang", vec![hold_fx()]), ("Pass", vec![])]);
        let mut hang = synced_chain(&bank, "Hang");
        let mut pass = synced_chain(&bank, "Pass");
        let guard = HoldGuard::on();
        let clearer = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(80));
            fx::effects::HOLD.store(false, Release);
        });
        let mut hang_buf = vec![0.5; 512];
        let mut pass_buf = vec![0.5; 512];
        let mut pass_buf2 = vec![0.5; 512];
        let jobs = vec![job(&mut hang, &mut hang_buf, 0), job(&mut pass, &mut pass_buf, 1), job(&mut pass, &mut pass_buf2, 2)];
        let mut fates = Vec::new();
        let started = Instant::now();
        inline(&jobs, &mut fates, Duration::from_millis(10));
        clearer.join().unwrap();
        drop(guard);
        assert!(started.elapsed() < Duration::from_secs(5), "coarse: it returned once the running chain finished");
        assert!(matches!(fates[0], Fate::Done(_)), "the running chain cannot be preempted, got {fates:?}");
        assert!(matches!(fates[1], Fate::Skipped), "past the budget the rest are skipped, got {fates:?}");
        assert!(matches!(fates[2], Fate::Skipped), "past the budget the rest are skipped, got {fates:?}");
        assert!(pass_buf.iter().all(|x| *x == 0.5) && pass_buf2.iter().all(|x| *x == 0.5), "skipped blocks are untouched");
        // With time to spare, inline runs every job.
        inline(&jobs, &mut fates, Duration::from_secs(5));
        assert_all_done(&fates);
    }

    #[test]
    fn the_pool_off_setting_runs_inline_and_never_dispatches() {
        let _g = gate();
        let _on = EnableGuard::off();
        let bank = bank_with(&[("Vol", vec![volume_fx()])]);
        let mut chain = synced_chain(&bank, "Vol");
        let mut buf = vec![0.5; 2048];
        let mut pool = Pool::new(2);
        let mut fates = Vec::new();
        pool.run(&[job(&mut chain, &mut buf, 0)], &mut fates, Duration::from_secs(5));
        assert_all_done(&fates);
        assert_eq!(pool.gen, 0, "nothing was dispatched to a worker");
        assert!(*buf.last().unwrap() < 0.35, "the chain still ran, last {}", buf[buf.len() - 1]);
    }

    #[test]
    fn a_batch_from_another_thread_runs_inline() {
        let _g = gate();
        let bank = bank_with(&[("Vol", vec![volume_fx()])]);
        let bank2 = bank.clone();
        let mut pool = Pool::new(2);
        let pool = std::thread::spawn(move || {
            let mut chain = synced_chain(&bank2, "Vol");
            let mut buf = vec![0.5; 2048];
            let mut fates = Vec::new();
            pool.run(&[job(&mut chain, &mut buf, 0)], &mut fates, Duration::from_secs(5));
            assert_all_done(&fates);
            assert_eq!(pool.gen, 0, "not dispatched: this thread is not the owner");
            assert!(*buf.last().unwrap() < 0.35, "ran inline and transformed, last {}", buf[buf.len() - 1]);
            pool
        })
        .join()
        .unwrap();
        assert_eq!(pool.workers(), 2);
    }

    #[test]
    fn a_panicking_chain_is_silenced_and_the_pool_carries_on() {
        let _g = gate();
        let bank = bank_with(&[("Vol", vec![volume_fx()])]);
        let mut bad = synced_chain(&bank, "Vol");
        let mut pass = synced_chain(&bank, "Vol");
        let mut pool = Pool::new(2);
        let panic_guard = PanicGuard::on();
        let mut bad_buf = vec![0.5; 512];
        let mut pass_buf = vec![0.5; 512];
        let mut fates = Vec::new();
        let jobs = vec![job(&mut bad, &mut bad_buf, PANIC_TAG), job(&mut pass, &mut pass_buf, 1)];
        let started = Instant::now();
        pool.run(&jobs, &mut fates, Duration::from_secs(5));
        assert!(started.elapsed() < Duration::from_secs(3), "coarse: the batch resolved instead of hanging");
        assert_all_done(&fates);
        assert!(bad_buf.iter().all(|x| *x == 0.0), "the panicking block was silenced");
        assert!(*pass_buf.last().unwrap() < 0.48, "the other chain ran, last {}", pass_buf[pass_buf.len() - 1]);
        assert!(pool.shared.workers.iter().all(|w| !w.busy.load(Relaxed)), "no worker was left busy");
        assert_eq!(pool.shared.slots[0].state.load(Acquire) & 0xff, DONE, "the panicking slot still resolved");
        // The next batch does not wait out its budget: `left` accounting survived.
        pass_buf.fill(0.5);
        let started = Instant::now();
        pool.run(&[job(&mut pass, &mut pass_buf, 1)], &mut fates, Duration::from_secs(2));
        assert_all_done(&fates);
        assert!(started.elapsed() < Duration::from_millis(1500), "the next batch was prompt, took {:?}", started.elapsed());
        // The inline path contains it too, on the calling thread.
        bad_buf.fill(0.5);
        inline(&[job(&mut bad, &mut bad_buf, PANIC_TAG)], &mut fates, Duration::from_secs(5));
        assert_all_done(&fates);
        assert!(bad_buf.iter().all(|x| *x == 0.0), "inline silenced the panicking block");
        // Disarmed, the (untouched) chain runs normally again.
        drop(panic_guard);
        bad_buf.fill(0.5);
        inline(&[job(&mut bad, &mut bad_buf, PANIC_TAG)], &mut fates, Duration::from_secs(5));
        assert_all_done(&fates);
        assert!(*bad_buf.last().unwrap() < 0.48, "the chain runs once it stops panicking, last {}", bad_buf[bad_buf.len() - 1]);
    }

    #[test]
    fn dropping_the_pool_reaps_idle_workers_and_detaches_a_stuck_one() {
        let _g = gate();
        let pool = Pool::new(2);
        let shared = pool.shared.clone();
        let started = Instant::now();
        drop(pool);
        assert!(started.elapsed() < Duration::from_secs(3), "coarse: an idle drop is prompt");
        assert!(shared.workers.iter().all(|w| w.done.load(Acquire)), "idle workers were reaped");
        // A worker stuck in a chain: the drop detaches it instead of
        // hanging, and it still hands the chain back afterwards.
        let bank = bank_with(&[("Hang", vec![hold_fx()])]);
        let mut hang = synced_chain(&bank, "Hang");
        let guard = HoldGuard::on();
        let mut pool = Pool::new(1);
        let mut hang_buf = vec![0.5; 512];
        let mut fates = Vec::new();
        pool.run(&[job(&mut hang, &mut hang_buf, 0)], &mut fates, Duration::from_millis(500));
        let Fate::Stuck(ticket) = fates[0] else { panic!("the held chain should be stuck, got {fates:?}") };
        let mut held = pool.hold(ticket, hang, hang_buf);
        let started = Instant::now();
        drop(pool);
        assert!(started.elapsed() < Duration::from_secs(3), "dropping with a stuck worker does not hang");
        drop(guard);
        let (chain, _) = held_back(&mut held);
        assert_eq!(chain.name, "Hang", "the detached worker still handed the chain back");
    }
}
