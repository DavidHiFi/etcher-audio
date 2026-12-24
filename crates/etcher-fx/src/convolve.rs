//! Plays a sound through a recorded space with no added delay.
//!
//! The first 256 samples of the recording are worked out sample by sample.
//! The next stretch goes in blocks of 256, the rest in blocks of 4096 whose
//! work is spread out, so no one audio block carries a big lump of it.
//!
//! Making or loading a space happens on a helper thread. The audio side only
//! picks up the finished one, fades across, and hands the old one back.

use crate::dsp::{coef, lp1_k, Lp1, Noise, Svf, SvfC};
use crate::spectral::{Fft, C};
use std::collections::VecDeque;
use std::f32::consts::SQRT_2;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering::{AcqRel, Acquire, Relaxed, Release}};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread::Thread;

const SMALL: usize = 256;
const BIG: usize = 4096;
/// Where the big blocks take over.
const LATE: usize = 2 * BIG;
const SMALL_PARTS: usize = LATE / SMALL - 1;
/// Steps the big blocks' work is spread over.
const STEPS: usize = BIG / SMALL;
/// The longest space, in seconds.
pub const LONGEST: f32 = 10.0;
/// Nothing under this counts as sound.
const HUSH: f32 = 1e-7;

pub const ROOMS: [&str; 10] = ["Small room", "Studio", "Chamber", "Concert hall", "Church", "Plate", "Spring", "Gated", "Reverse", "Small speaker"];

/// Reads a sound file as left and right at the wanted rate.
pub type Opener = fn(&str, u32) -> Result<Vec<[f32; 2]>, String>;
static OPENER: OnceLock<Opener> = OnceLock::new();

/// How the helper thread reads sound files. The first one given stays.
pub fn set_opener(f: Opener) {
    let _ = OPENER.set(f);
}

/// One frequency of both sides: left re, im, right re, im.
type Bin = [f32; 4];

fn small_fft() -> &'static Fft {
    static F: OnceLock<Fft> = OnceLock::new();
    F.get_or_init(|| Fft::new(2 * SMALL))
}

fn big_fft() -> &'static Fft {
    static F: OnceLock<Fft> = OnceLock::new();
    F.get_or_init(|| Fft::new(2 * BIG))
}

/// Both sides went through one transform as re and im. This pulls them apart.
fn split(x: &[C], out: &mut [Bin]) {
    let n = x.len();
    for (k, o) in out.iter_mut().enumerate() {
        let (a, b) = (x[k], x[(n - k) & (n - 1)]);
        *o = [0.5 * (a[0] + b[0]), 0.5 * (a[1] - b[1]), 0.5 * (a[1] + b[1]), 0.5 * (b[0] - a[0])];
    }
}

/// The other way round, scaled so the transform back comes out right.
fn join(y: &[Bin], x: &mut [C]) {
    let n = x.len();
    let g = 1.0 / n as f32;
    for (k, b) in y.iter().enumerate() {
        let [l, m, r, s] = *b;
        x[(n - k) & (n - 1)] = [(l + s) * g, (r - m) * g];
        x[k] = [(l - s) * g, (m + r) * g];
    }
}

fn add_product(acc: &mut [Bin], x: &[Bin], h: &[Bin]) {
    for ((a, x), h) in acc.iter_mut().zip(x).zip(h) {
        a[0] += x[0] * h[0] - x[1] * h[1];
        a[1] += x[0] * h[1] + x[1] * h[0];
        a[2] += x[2] * h[2] - x[3] * h[3];
        a[3] += x[2] * h[3] + x[3] * h[2];
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sum = [0.0f32; 8];
    for (a, b) in a.chunks_exact(8).zip(b.chunks_exact(8)) {
        for i in 0..8 {
            sum[i] += a[i] * b[i];
        }
    }
    sum.iter().sum()
}

/// One block size's share of a space, with room for the sums.
struct Part {
    size: usize,
    count: usize,
    h: Vec<Bin>,
    acc: Vec<Bin>,
    done: Vec<[f32; 2]>,
    out: Vec<[f32; 2]>,
}

impl Part {
    fn new(sound: &[[f32; 2]], size: usize, fft: &Fft) -> Part {
        let count = sound.len().div_ceil(size);
        let mut h = vec![[0.0; 4]; count * (size + 1)];
        let mut x = vec![[0.0; 2]; 2 * size];
        for (piece, h) in sound.chunks(size).zip(h.chunks_exact_mut(size + 1)) {
            x.fill([0.0; 2]);
            x[..piece.len()].copy_from_slice(piece);
            fft.run(&mut x, false);
            split(&x, h);
        }
        Part { size, count, h, acc: vec![[0.0; 4]; size + 1], done: vec![[0.0; 2]; size], out: vec![[0.0; 2]; size] }
    }

    /// Adds pieces `from..to`, as far as there is a past for them.
    fn add(&mut self, past: &Past, from: usize, to: usize) {
        let w = self.size + 1;
        for p in from..to.min(past.ok) {
            add_product(&mut self.acc, past.get(p), &self.h[p * w..(p + 1) * w]);
        }
    }

    fn finish(&mut self, work: &mut [C], fft: &Fft) {
        join(&self.acc, work);
        fft.run(work, true);
        self.done.copy_from_slice(&work[self.size..]);
        self.acc.fill([0.0; 4]);
    }

    fn clear(&mut self) {
        self.acc.fill([0.0; 4]);
        self.done.fill([0.0; 2]);
        self.out.fill([0.0; 2]);
    }
}

/// A space, ready to play.
pub struct Space {
    /// The first samples, last one first.
    head: [Vec<f32>; 2],
    small: Part,
    big: Part,
    len: usize,
}

impl Space {
    pub fn new(sound: &[[f32; 2]]) -> Space {
        let head = [0, 1].map(|c| (0..SMALL).rev().map(|i| sound.get(i).map_or(0.0, |s| s[c])).collect());
        let upto = |n: usize| sound.len().min(n);
        Space {
            head,
            small: Part::new(&sound[upto(SMALL)..upto(LATE)], SMALL, small_fft()),
            big: Part::new(&sound[upto(LATE)..], BIG, big_fft()),
            len: sound.len(),
        }
    }

    #[inline]
    fn at(&self, lines: &[Vec<f32>; 2], pos: usize) -> [f32; 2] {
        let i = pos % SMALL;
        let (s, b) = (self.small.out[i], self.big.out[pos % BIG]);
        [0, 1].map(|c| dot(&self.head[c], &lines[c][i + 1..i + 1 + SMALL]) + s[c] + b[c])
    }

    fn clear(&mut self) {
        self.small.clear();
        self.big.clear();
    }
}

/// What went in lately, already transformed, newest first.
struct Past {
    width: usize,
    room: usize,
    bins: Vec<Bin>,
    at: usize,
    /// How many blocks are real.
    ok: usize,
}

impl Past {
    fn new(size: usize, room: usize) -> Past {
        Past { width: size + 1, room, bins: vec![[0.0; 4]; room * (size + 1)], at: 0, ok: 0 }
    }
    fn get(&self, p: usize) -> &[Bin] {
        let i = (self.at + p) % self.room;
        &self.bins[i * self.width..(i + 1) * self.width]
    }
    fn push(&mut self, x: &[C]) {
        self.at = (self.at + self.room - 1) % self.room;
        self.ok = (self.ok + 1).min(self.room);
        split(x, &mut self.bins[self.at * self.width..(self.at + 1) * self.width]);
    }
}

pub struct Convolver {
    order: Arc<Order>,
    ring: Vec<[f32; 2]>,
    lines: [Vec<f32>; 2],
    pos: usize,
    small: Past,
    big: Past,
    work: Vec<C>,
    now: Option<Box<Space>>,
    next: Option<Box<Space>>,
    /// The next one's late part is ready, so the fade is on.
    fading: bool,
    fade: f32,
    fade_step: f32,
    /// False until it hears something, and again once it has rung out.
    live: bool,
    quiet: usize,
}

impl Convolver {
    pub fn new(rate: f32) -> Convolver {
        let late = ((LONGEST * rate) as usize).saturating_sub(LATE).div_ceil(BIG).max(1);
        Convolver {
            order: Order::new(rate),
            ring: vec![[0.0; 2]; LATE],
            lines: [vec![0.0; 2 * SMALL], vec![0.0; 2 * SMALL]],
            pos: 0,
            small: Past::new(SMALL, SMALL_PARTS),
            big: Past::new(BIG, late),
            work: vec![[0.0; 2]; LATE],
            now: None,
            next: None,
            fading: false,
            fade: 0.0,
            fade_step: 1.0 / (0.06 * rate),
            live: false,
            quiet: 0,
        }
    }

    pub fn order(&self) -> &Order {
        &self.order
    }

    /// Nothing has sounded yet and the space asked for is still being made.
    pub fn warming(&self) -> bool {
        !self.live && self.order.busy()
    }

    /// Picks up a finished space. Call once per block.
    pub fn poll(&mut self) {
        // The slot for the old one has to be free, so it never waits here.
        if self.next.is_some() || !self.order.old.load(Acquire).is_null() {
            return;
        }
        let Some(new) = take(&self.order.made) else { return };
        if self.live {
            self.next = Some(new);
            self.fading = false;
            self.fade = 0.0;
        } else if let Some(old) = self.now.replace(new) {
            self.order.give_back(old);
        }
    }

    #[inline]
    pub fn tick(&mut self, x: [f32; 2]) -> [f32; 2] {
        if x[0].abs() < HUSH && x[1].abs() < HUSH {
            if !self.live {
                return [0.0; 2];
            }
            self.quiet += 1;
            if self.next.is_none() && self.quiet > self.now.as_ref().map_or(0, |s| s.len) + 2 * LATE {
                self.live = false;
                return [0.0; 2];
            }
        } else {
            self.quiet = 0;
            if !self.live {
                self.restart();
            }
        }
        let i = self.pos % SMALL;
        for (line, x) in self.lines.iter_mut().zip(x) {
            line[i] = x;
            line[i + SMALL] = x;
        }
        self.ring[self.pos] = x;
        let mut y = self.now.as_ref().map_or([0.0; 2], |s| s.at(&self.lines, self.pos));
        if self.fading {
            if let Some(s) = &self.next {
                let to = s.at(&self.lines, self.pos);
                self.fade = (self.fade + self.fade_step).min(1.0);
                y = [0, 1].map(|c| y[c] + (to[c] - y[c]) * self.fade);
            }
            if self.fade >= 1.0 {
                self.fading = false;
                if let Some(old) = std::mem::replace(&mut self.now, self.next.take()) {
                    self.order.give_back(old);
                }
            }
        }
        self.pos = (self.pos + 1) % LATE;
        if self.pos % SMALL == 0 {
            self.block();
        }
        y
    }

    fn restart(&mut self) {
        self.live = true;
        self.pos = 0;
        self.ring.fill([0.0; 2]);
        self.lines.iter_mut().for_each(|l| l.fill(0.0));
        self.small.ok = 0;
        self.big.ok = 0;
        // Nothing is sounding, so a waiting space can step straight in.
        self.fading = false;
        self.fade = 0.0;
        if let Some(new) = self.next.take() {
            if let Some(old) = self.now.replace(new) {
                self.order.give_back(old);
            }
        }
        if let Some(s) = &mut self.now {
            s.clear();
        }
    }

    /// Drops whatever is still ringing.
    pub fn stop(&mut self) {
        self.live = false;
    }

    fn block(&mut self) {
        let work = &mut self.work[..2 * SMALL];
        for (k, w) in work.iter_mut().enumerate() {
            *w = self.ring[(self.pos + LATE - 2 * SMALL + k) % LATE];
        }
        small_fft().run(work, false);
        self.small.push(work);
        for s in self.now.iter_mut().chain(self.next.iter_mut()) {
            s.small.add(&self.small, 0, s.small.count);
            s.small.finish(work, small_fft());
            std::mem::swap(&mut s.small.out, &mut s.small.done);
        }

        let step = self.pos / SMALL % STEPS;
        if step == 0 {
            for (k, w) in self.work.iter_mut().enumerate() {
                *w = self.ring[(self.pos + k) % LATE];
            }
            big_fft().run(&mut self.work, false);
            self.big.push(&self.work);
            for s in self.now.iter_mut().chain(self.next.iter_mut()) {
                std::mem::swap(&mut s.big.out, &mut s.big.done);
                s.big.acc.fill([0.0; 4]);
            }
            // A new space joins at one of these points and has its late part
            // ready at the next one. Its fade starts then.
            if self.next.is_some() {
                if self.fade < 0.0 {
                    self.fade = 0.0;
                    self.fading = true;
                } else if !self.fading {
                    self.fade = -1.0;
                }
            }
        } else {
            for s in self.now.iter_mut().chain(self.next.iter_mut()) {
                if step == STEPS - 1 {
                    s.big.finish(&mut self.work, big_fft());
                } else {
                    let n = s.big.count;
                    s.big.add(&self.big, n * (step - 1) / (STEPS - 2), n * step / (STEPS - 2));
                }
            }
        }
    }
}

// ------------------------------------------------------------ the helper

/// What one effect wants, and what has been made for it. Neither side waits.
pub struct Order {
    rate: f32,
    /// Room, attack in ms, decay in s, size in %.
    want: [AtomicU32; 4],
    asked: AtomicU32,
    done: AtomicU32,
    file: Mutex<String>,
    /// The file last read, or nothing if it would not open. Helper only.
    read: Mutex<Option<(String, Option<Arc<Vec<[f32; 2]>>>)>>,
    made: AtomicPtr<Space>,
    old: AtomicPtr<Space>,
}

static ORDERS: Mutex<Vec<Weak<Order>>> = Mutex::new(Vec::new());

fn helper() -> Option<&'static Thread> {
    static T: OnceLock<Option<Thread>> = OnceLock::new();
    T.get_or_init(|| {
        let run = || loop {
            pass();
            std::thread::park();
        };
        std::thread::Builder::new().name("etcher-spaces".into()).spawn(run).ok().map(|h| h.thread().clone())
    })
    .as_ref()
}

fn pass() {
    let mut todo: VecDeque<Arc<Order>> = {
        let mut all = ORDERS.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|o| o.strong_count() > 0);
        all.iter().filter_map(Weak::upgrade).collect()
    };
    while let Some(o) = todo.pop_front() {
        drop(take(&o.old));
        // The last one holding it: the effect is gone.
        if Arc::strong_count(&o) == 1 {
            continue;
        }
        let asked = o.asked.load(Acquire);
        if asked != o.done.load(Relaxed) {
            let new = Box::into_raw(Box::new(o.make()));
            let unseen = o.made.swap(new, AcqRel);
            if !unseen.is_null() {
                // SAFETY: it came from Box::into_raw and the swap made us its only owner.
                drop(unsafe { Box::from_raw(unseen) });
            }
            o.done.store(asked, Release);
            todo.push_back(o);
        }
    }
}

fn take(slot: &AtomicPtr<Space>) -> Option<Box<Space>> {
    let p = slot.swap(null_mut(), AcqRel);
    // SAFETY: only Box::into_raw pointers go in, and the swap made us the only owner.
    (!p.is_null()).then(|| unsafe { Box::from_raw(p) })
}

impl Order {
    fn new(rate: f32) -> Arc<Order> {
        let o = Arc::new(Order {
            rate,
            want: Default::default(),
            asked: AtomicU32::new(0),
            done: AtomicU32::new(0),
            file: Mutex::new(String::with_capacity(1024)),
            read: Mutex::new(None),
            made: AtomicPtr::new(null_mut()),
            old: AtomicPtr::new(null_mut()),
        });
        ORDERS.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(&o));
        o
    }

    fn busy(&self) -> bool {
        self.asked.load(Acquire) != self.done.load(Acquire) && helper().is_some()
    }

    /// Asks for a space if this differs from the last ask.
    pub fn want(&self, want: [f32; 4]) {
        let new = want.map(f32::to_bits);
        let same = self.want.iter().zip(new).all(|(a, b)| a.load(Relaxed) == b);
        if same && self.asked.load(Relaxed) != 0 {
            return;
        }
        for (a, b) in self.want.iter().zip(new) {
            a.store(b, Relaxed);
        }
        self.ask();
    }

    /// Your own recording, or "" for the built-in rooms. False means try again next block.
    pub fn file(&self, name: &str) -> bool {
        let Ok(mut f) = self.file.try_lock() else { return false };
        if *f != name {
            f.clear();
            f.push_str(name);
            drop(f);
            if self.asked.load(Relaxed) != 0 {
                self.ask();
            }
        }
        true
    }

    fn ask(&self) {
        // 0 means never asked, so a wrap skips it.
        let n = self.asked.load(Relaxed).wrapping_add(1).max(1);
        self.asked.store(n, Release);
        if let Some(t) = helper() {
            t.unpark();
        }
    }

    fn give_back(&self, s: Box<Space>) {
        let before = self.old.swap(Box::into_raw(s), AcqRel);
        debug_assert!(before.is_null());
        if let Some(t) = helper() {
            t.unpark();
        }
        if !before.is_null() {
            // SAFETY: as in `take`.
            drop(unsafe { Box::from_raw(before) });
        }
    }

    fn make(&self) -> Space {
        let [room, attack, decay, size] = [0, 1, 2, 3].map(|i| f32::from_bits(self.want[i].load(Relaxed)));
        let file = self.file.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let own = if file.is_empty() { None } else { self.open(file) };
        let built;
        let raw: &[[f32; 2]] = match &own {
            Some(s) => s,
            None => {
                built = room_sound(room as usize, self.rate);
                &built
            }
        };
        Space::new(&shape(raw, self.rate, attack, decay, size / 100.0))
    }

    fn open(&self, file: String) -> Option<Arc<Vec<[f32; 2]>>> {
        let mut read = self.read.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((name, sound)) = &*read {
            if *name == file {
                return sound.clone();
            }
        }
        let sound = OPENER.get().and_then(|open| open(&file, self.rate as u32).ok()).filter(|s| s.iter().any(|f| f[0] != 0.0 || f[1] != 0.0)).map(|mut s| {
            s.truncate((LONGEST * self.rate * 5.0) as usize);
            Arc::new(s)
        });
        *read = Some((file, sound.clone()));
        sound
    }
}

impl Drop for Order {
    fn drop(&mut self) {
        take(&self.made);
        take(&self.old);
    }
}

// ------------------------------------------------------------ the spaces

/// Stretches, levels and trims a raw recording.
fn shape(raw: &[[f32; 2]], rate: f32, attack_ms: f32, decay_s: f32, size: f32) -> Vec<[f32; 2]> {
    let size = if size.is_finite() { size.clamp(0.05, 10.0) } else { 1.0 };
    let longest = (LONGEST * rate) as usize;
    let mut s: Vec<[f32; 2]> = if size == 1.0 {
        raw.iter().take(longest).copied().collect()
    } else {
        let mut src = raw.to_vec();
        if size < 1.0 {
            // Squeezing it raises every pitch, so the top goes first.
            let c = SvfC::new(0.45 * size * rate, SQRT_2, rate);
            let mut f = [[Svf::default(); 2]; 2];
            for x in src.iter_mut() {
                for (x, f) in x.iter_mut().zip(&mut f) {
                    *x = f[0].tick(&c, *x).0;
                    *x = f[1].tick(&c, *x).0;
                }
            }
        }
        let at = |i: usize, c: usize| src.get(i).map_or(0.0, |x| x[c]);
        (0..((raw.len() as f32 * size) as usize).clamp(1, longest))
            .map(|i| {
                let p = i as f64 / size as f64;
                let (n, t) = (p as usize, p.fract() as f32);
                [0, 1].map(|c| {
                    let (x0, x1, x2, x3) = (if n == 0 { 0.0 } else { at(n - 1, c) }, at(n, c), at(n + 1, c), at(n + 2, c));
                    let (a, b) = (x0 - 2.5 * x1 + 2.0 * x2 - 0.5 * x3, 0.5 * (x3 - x0) + 1.5 * (x1 - x2));
                    ((b * t + a) * t + 0.5 * (x2 - x0)) * t + x1
                })
            })
            .collect()
    };
    for x in s.iter_mut().flatten() {
        if !x.is_finite() {
            *x = 0.0;
        }
    }
    // Every space plays noise back about as loud as it went in.
    let power = [0, 1].map(|c| s.iter().map(|x| x[c] as f64 * x[c] as f64).sum::<f64>());
    let level = (1.0 / power[0].max(power[1]).max(1e-20).sqrt()) as f32;
    let attack = attack_ms.max(0.0) * 0.001 * rate;
    // At the top of its range the recording rings out as it is.
    let fall = if decay_s >= 20.0 { 1.0 } else { coef(decay_s.max(0.02) * 1000.0 / 6.908, rate) };
    let mut env = level;
    for (i, x) in s.iter_mut().enumerate() {
        let up = if (i as f32) < attack { i as f32 / attack } else { 1.0 };
        *x = x.map(|v| v * env * up * up);
        env *= fall;
    }
    let top = s.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()));
    let end = s.iter().rposition(|x| x[0].abs().max(x[1].abs()) > top * 3e-5).map_or(1, |i| i + 1);
    let cut = end == longest;
    s.truncate(end);
    if cut {
        let n = ((0.05 * rate) as usize).min(end);
        for (i, x) in s[end - n..].iter_mut().enumerate() {
            *x = x.map(|v| v * (1.0 - i as f32 / n as f32));
        }
    }
    s
}

struct Room {
    /// Seconds to fall 60 dB: lows, mids, highs.
    ring: [f32; 3],
    /// First reflection, in ms.
    gap: f32,
    /// How long the tail takes to build, in ms.
    rise: f32,
    /// How strong the first reflections are against the tail.
    early: f32,
    top: f32,
    seed: u32,
}

/// Our own spaces, worked out rather than recorded.
fn room_sound(i: usize, rate: f32) -> Vec<[f32; 2]> {
    let r = |low, mid, high, gap, rise, early, top, seed| Room { ring: [low, mid, high], gap, rise, early, top, seed };
    match i {
        0 => tail(&r(0.35, 0.32, 0.22, 2.0, 3.0, 1.2, 9000.0, 11), rate),
        1 => tail(&r(0.4, 0.5, 0.4, 5.0, 6.0, 0.9, 14_000.0, 23), rate),
        2 => tail(&r(1.2, 1.3, 0.9, 7.0, 12.0, 0.5, 11_000.0, 37), rate),
        3 => tail(&r(2.5, 2.2, 1.3, 18.0, 45.0, 0.45, 9000.0, 41), rate),
        4 => tail(&r(5.5, 4.6, 2.0, 28.0, 90.0, 0.25, 7000.0, 53), rate),
        5 => tail(&r(1.6, 2.2, 1.8, 0.0, 1.0, 0.0, 15_000.0, 67), rate),
        6 => spring(rate),
        7 => {
            let mut s = tail(&r(20.0, 20.0, 20.0, 3.0, 4.0, 0.3, 12_000.0, 79), rate);
            let (n, end) = ((0.02 * rate) as usize, (0.28 * rate) as usize);
            s.truncate(end);
            for (i, x) in s.iter_mut().rev().take(n).enumerate() {
                *x = x.map(|v| v * i as f32 / n as f32);
            }
            s
        }
        8 => {
            let mut s = tail(&r(1.4, 1.3, 1.0, 0.0, 1.0, 0.0, 11_000.0, 83), rate);
            s.truncate((0.9 * rate) as usize);
            s.reverse();
            let n = (0.004 * rate) as usize;
            for (i, x) in s.iter_mut().rev().take(n).enumerate() {
                *x = x.map(|v| v * i as f32 / n as f32);
            }
            s
        }
        _ => {
            let mut s = tail(&r(0.05, 0.07, 0.05, 0.3, 0.2, 1.5, 4000.0, 97), rate);
            let k = lp1_k(420.0, rate);
            let mut lows = [Lp1::default(); 2];
            for x in s.iter_mut() {
                for (x, l) in x.iter_mut().zip(&mut lows) {
                    *x -= l.tick(k, *x);
                }
            }
            s
        }
    }
}

fn tail(r: &Room, rate: f32) -> Vec<[f32; 2]> {
    let long = r.ring.iter().fold(0.0f32, |m, v| m.max(*v));
    let n = (((long * 1.6).min(LONGEST) + 0.02) * rate) as usize;
    let gap = (r.gap * 0.001 * rate) as usize;
    let mut noise = Noise::new(r.seed.wrapping_mul(0x9e37_79b9));
    let mut out = vec![[0.0; 2]; n + gap];
    let fall = r.ring.map(|s| coef(s * 1000.0 / 6.908, rate));
    let mut env = [1.0f32; 3];
    let (kl, kh, kt) = (lp1_k(300.0, rate), lp1_k(4000.0, rate), lp1_k(r.top, rate));
    let mut f = [[Lp1::default(); 3]; 2];
    let rise = (r.rise * 0.001 * rate).max(1.0);
    for (i, x) in out[gap..].iter_mut().enumerate() {
        let up = 1.0 - (-3.0 * i as f32 / rise).exp();
        for (x, f) in x.iter_mut().zip(&mut f) {
            let v = noise.next();
            let low = f[0].tick(kl, v);
            let mid = f[1].tick(kh, v);
            // Lows of plain noise are weak next to a real room's.
            let y = 2.0 * low * env[0] + (mid - low) * env[1] + (v - mid) * env[2];
            *x = f[2].tick(kt, y) * up;
        }
        for (e, k) in env.iter_mut().zip(fall) {
            *e *= k;
        }
    }
    // The first bounces off the walls, on their own before the tail.
    let mut t = r.gap.max(0.5) * 0.001 * rate;
    for b in 0..14 {
        if r.early == 0.0 {
            break;
        }
        for c in 0..2 {
            let at = (t * (1.0 + 0.12 * noise.next())) as usize;
            let v = r.early * 6.0 * 0.82f32.powi(b) * if noise.next() > 0.0 { 1.0 } else { -1.0 };
            // Two samples wide, so it is not a bare click.
            for (k, g) in [(0, 0.6), (1, 0.4)] {
                if let Some(x) = out.get_mut(at + k) {
                    x[c] += v * g;
                }
            }
        }
        t *= 1.28;
    }
    out
}

/// Two springs: each bounce smears its highs later than its lows.
fn spring(rate: f32) -> Vec<[f32; 2]> {
    let n = (2.4 * rate) as usize;
    let mut out = vec![[0.0; 2]; n];
    let k = lp1_k(4200.0, rate);
    for (c, (ms, loss)) in [(33.0f32, 0.74f32), (41.0, 0.71)].into_iter().enumerate() {
        let hop = (ms * 0.001 * rate) as usize;
        let mut loop_ = vec![0.0f32; hop];
        let mut ap = [[0.0f32; 2]; 90];
        let mut top = [Lp1::default(); 2];
        for i in 0..n {
            let mut x = loop_[i % hop] * -loss + if i == 0 { 1.0 } else { 0.0 };
            for s in ap.iter_mut() {
                let y = 0.62 * (x - s[1]) + s[0];
                *s = [x, y];
                x = y;
            }
            x = top[0].tick(k, x);
            loop_[i % hop] = x;
            let y = top[1].tick(k, x);
            out[i][c] += y;
            out[i][1 - c] += 0.35 * y;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(n: usize, seed: u32, fall: f32) -> Vec<[f32; 2]> {
        let mut r = Noise::new(seed);
        let mut e = 1.0;
        (0..n)
            .map(|_| {
                e *= fall;
                [r.next() * e, r.next() * e]
            })
            .collect()
    }

    /// The slow, obvious way.
    fn plain(x: &[[f32; 2]], h: &[[f32; 2]], at: usize) -> [f64; 2] {
        [0, 1].map(|c| (0..=at.min(h.len() - 1)).map(|i| h[i][c] as f64 * x[at - i][c] as f64).sum())
    }

    #[test]
    fn matches_the_slow_way_sample_for_sample() {
        // Lengths each side of every place the block sizes change over.
        for len in [1, 255, 256, 257, 511, 8191, 8193, 21_000] {
            let h = sound(len, 5, 0.9999);
            let x = sound(30_000, 9, 1.0);
            let mut c = Convolver::new(48_000.0);
            c.now = Some(Box::new(Space::new(&h)));
            let y: Vec<[f32; 2]> = x.iter().map(|x| c.tick(*x)).collect();
            for at in (0..x.len()).step_by(233).chain([0, 1, 255, 256, 257, 8191, 8192, 8193, 12_288, 16_384, 29_999]) {
                let want = plain(&x, &h, at);
                for s in 0..2 {
                    let off = (y[at][s] as f64 - want[s]).abs();
                    assert!(off < 2e-3, "{len} long, sample {at}: {} not {}", y[at][s], want[s]);
                }
            }
        }
    }

    #[test]
    fn a_new_space_fades_in_whole() {
        let (a, b) = (sound(20_000, 3, 0.9998), sound(20_000, 4, 0.9998));
        let x = sound(60_000, 9, 1.0);
        let mut c = Convolver::new(48_000.0);
        c.now = Some(Box::new(Space::new(&a)));
        let y: Vec<[f32; 2]> = x
            .iter()
            .enumerate()
            .map(|(i, x)| {
                if i == 21_111 {
                    c.next = Some(Box::new(Space::new(&b)));
                }
                c.tick(*x)
            })
            .collect();
        for (at, h) in [(21_000, &a), (24_000, &a), (40_000, &b), (59_000, &b)] {
            let want = plain(&x, h, at);
            assert!((y[at][0] as f64 - want[0]).abs() < 2e-3, "sample {at}: {} not {}", y[at][0], want[0]);
        }
    }

    #[test]
    fn rests_after_it_rings_out_and_starts_clean() {
        let h = sound(9000, 5, 0.9995);
        let mut c = Convolver::new(48_000.0);
        c.now = Some(Box::new(Space::new(&h)));
        let x = sound(5000, 2, 1.0);
        let first: Vec<_> = x.iter().map(|x| c.tick(*x)).collect();
        for _ in 0..40_000 {
            c.tick([0.0; 2]);
        }
        assert!(!c.live);
        let again: Vec<_> = x.iter().map(|x| c.tick(*x)).collect();
        assert_eq!(first, again);
    }

    #[test]
    fn every_room_is_level_and_different() {
        let mut seen: Vec<usize> = vec![];
        for i in 0..ROOMS.len() {
            let s = shape(&room_sound(i, 48_000.0), 48_000.0, 0.0, 20.0, 1.0);
            assert!(s.iter().flatten().all(|v| v.is_finite()), "{}", ROOMS[i]);
            let p = [0, 1].map(|c| s.iter().map(|x| x[c] * x[c]).sum::<f32>());
            assert!((p[0].max(p[1]) - 1.0).abs() < 0.01 && p[0].min(p[1]) > 0.3, "{}: {p:?}", ROOMS[i]);
            assert!(s.len() <= 480_000 && !seen.contains(&s.len()), "{}: {}", ROOMS[i], s.len());
            seen.push(s.len());
        }
    }

    #[test]
    fn size_and_decay_do_what_they_say() {
        let raw = sound(48_000, 5, 1.0);
        let n = |decay, size| shape(&raw, 48_000.0, 0.0, decay, size).len();
        assert_eq!(n(20.0, 1.0), 48_000);
        assert!(n(20.0, 0.5).abs_diff(24_000) < 5 && n(20.0, 2.0).abs_diff(96_000) < 5);
        // 90 dB down takes one and a half times the 60 dB time.
        assert!(n(0.4, 1.0).abs_diff(28_800) < 3000, "{}", n(0.4, 1.0));
        assert_eq!(shape(&[[0.0; 2]; 10], 48_000.0, 0.0, 1.0, 1.0).len(), 1);
    }
}
