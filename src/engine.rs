//! Runs the mixer on its own thread, swaps in session changes without a
//! restart, and reports how it is doing.

use crate::applog;
use crate::fx::Bank;
use crate::session::{self, Ctl, Live, Session};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Shared {
    running: AtomicBool,
    error: Mutex<Option<String>>,
}

pub struct Engine {
    shared: Arc<Shared>,
    bank: Arc<Bank>,
    ctl: Arc<Ctl>,
    run: Mutex<Option<Run>>,
    /// Held across a whole start or stop, so two at once (page, Stream Deck, MIDI) never spawn two mixers.
    life: Mutex<()>,
    /// An old mixer thread that did not stop in time and is still finishing on its own.
    lingering: Arc<AtomicBool>,
    /// Last published meters snapshot and when it was taken. Shared as an
    /// `Arc` so a status poll clones a pointer, not the whole `Live`.
    live_cache: Mutex<(Instant, Arc<Live>)>,
    /// What the browser is previewing, for the page. The mixer has its own copy.
    preview: Mutex<Option<session::PreviewReq>>,
}

struct Run {
    handle: JoinHandle<()>,
    started: Instant,
}

pub struct Status {
    pub running: bool,
    pub since_s: u64,
    pub error: Option<String>,
    /// Shared snapshot of the mix thread's published meters; refreshing it
    /// is throttled to the publish cadence (see `live_snapshot`).
    pub live: Arc<Live>,
}

impl Engine {
    pub fn new(bank: Arc<Bank>) -> Self {
        Self {
            shared: Arc::default(),
            bank,
            ctl: Arc::new(Ctl::new(session::recordings_dir())),
            run: Mutex::new(None),
            life: Mutex::new(()),
            lingering: Arc::default(),
            live_cache: Mutex::new((Instant::now(), Arc::new(Live::default()))),
            preview: Mutex::new(None),
        }
    }

    /// The live effects setup every running chain reads.
    pub fn bank(&self) -> &Arc<Bank> {
        &self.bank
    }

    pub fn start(&self, s: Session, cue_device: &str, pdc_on: bool) -> Result<(), String> {
        let _life = self.life.lock().unwrap_or_else(|e| e.into_inner());
        if !self.stop_inner() {
            return Err("The old mixer is still shutting down (a plug-in is slow to let go). Try again in a few seconds.".into());
        }
        s.check()?;
        let shared = Arc::clone(&self.shared);
        *shared.error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.ctl.stop.store(false, Ordering::SeqCst);
        *self.ctl.pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.ctl.live.lock().unwrap_or_else(|e| e.into_inner()) = Live::default();
        *self.live_cache.lock().unwrap_or_else(|e| e.into_inner()) = (Instant::now(), Arc::new(Live::default()));
        // The old mixer has stopped, so nothing reads the mailbox now.
        self.ctl.routing.clear();
        self.ctl.routing.post(session::routing_table(&s));
        // Seed the cue device before the thread starts, so the first blocks
        // already hear it (or correctly stay off) with no hand-over race.
        *self.ctl.cue.lock().unwrap_or_else(|e| e.into_inner()) = Some(cue_device.to_string());
        *self.ctl.pdc.lock().unwrap_or_else(|e| e.into_inner()) = Some(pdc_on);
        // A preview never outlives a stop.
        self.set_preview(None);
        shared.running.store(true, Ordering::SeqCst);
        let ctl = Arc::clone(&self.ctl);
        let bank = Arc::clone(&self.bank);
        let (tracks, returns) = (s.tracks.len(), s.returns.len());
        let handle = std::thread::Builder::new()
            .name("mixer".into())
            .spawn(move || {
                if let Err(e) = session::run_until(s, &ctl, &bank) {
                    applog::error("routing", format!("the mixer stopped: {e}"));
                    *shared.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                }
                ctl.recording.store(false, Ordering::SeqCst);
                shared.running.store(false, Ordering::SeqCst);
            })
            .map_err(|e| {
                self.shared.running.store(false, Ordering::SeqCst);
                e.to_string()
            })?;
        applog::info("routing", format!("mixer on: {tracks} track{}, {returns} return{}", if tracks == 1 { "" } else { "s" }, if returns == 1 { "" } else { "s" }));
        *self.run.lock().unwrap_or_else(|e| e.into_inner()) = Some(Run { handle, started: Instant::now() });
        Ok(())
    }

    /// Hand the mixer a new cue (solo-listen) device, bare name, empty for
    /// off. It swaps in on the next block; the mix thread runs its collision
    /// guard against the session it is playing. Posting while the mixer is
    /// off is harmless: the next start reseeds the mailbox from settings.
    pub fn set_cue(&self, dev: &str) {
        *self.ctl.cue.lock().unwrap_or_else(|e| e.into_inner()) = Some(dev.to_string());
    }

    /// Hand the mixer the delay compensation switch. It applies on the
    /// next block; posting while off is harmless (start reseeds it).
    pub fn set_pdc(&self, on: bool) {
        *self.ctl.pdc.lock().unwrap_or_else(|e| e.into_inner()) = Some(on);
    }

    /// Try one effect on a strip, heard only on the cue output, or stop with
    /// None. It swaps in on the next block and is never saved.
    pub fn set_preview(&self, p: Option<session::PreviewReq>) {
        // Both under one lock, so two calls at once cannot leave them apart.
        let mut cur = self.preview.lock().unwrap_or_else(|e| e.into_inner());
        *self.ctl.preview.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.clone());
        *cur = p;
    }

    /// Wait for the mixer to pick up the last preview change, so the plugin
    /// list holds the new preview and not the one it replaced. The mixer keeps
    /// the mailbox locked while it builds, so empty means built.
    pub fn preview_landed(&self, max: Duration) -> bool {
        let t = Instant::now();
        loop {
            if self.ctl.preview.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
                return true;
            }
            if t.elapsed() >= max || !self.is_running() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// What is being previewed now; nothing while the mixer is off.
    pub fn preview(&self) -> Option<session::PreviewReq> {
        if !self.is_running() {
            return None;
        }
        self.preview.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Hand the running mixer a new session. It swaps in on the next block,
    /// so levels glide and nothing clicks. False when the mixer is off.
    pub fn update(&self, s: &Session) -> bool {
        if !self.is_running() {
            return false;
        }
        self.ctl.routing.post(session::routing_table(s));
        // Clone outside the lock: the mix thread needs `pending` on its
        // next block, and a whole-session clone under it delays the swap.
        let next = s.clone();
        *self.ctl.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(next);
        true
    }

    pub fn stop(&self) {
        let _life = self.life.lock().unwrap_or_else(|e| e.into_inner());
        self.stop_inner();
    }

    /// Stop the mixer. False when an old mixer thread is still alive, so a new one must not start.
    fn stop_inner(&self) -> bool {
        let run = self.run.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(run) = run {
            self.ctl.stop.store(true, Ordering::SeqCst);
            // Never wait for ever on a mixer thread stuck in a plug-in: join it aside and cap the wait.
            self.lingering.store(true, Ordering::SeqCst);
            let lingering = Arc::clone(&self.lingering);
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = run.handle.join();
                lingering.store(false, Ordering::SeqCst);
                let _ = tx.send(());
            });
            if rx.recv_timeout(std::time::Duration::from_secs(5)).is_err() {
                applog::error("routing", "the mixer did not stop within 5 seconds; it is still shutting down on its own");
                return false;
            }
            if self.shared.error.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
                applog::info("routing", "mixer off");
            }
        }
        !self.lingering.load(Ordering::SeqCst)
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::SeqCst)
    }

    /// Fire, release or stop clips on the running mixer.
    pub fn clip(&self, cmd: crate::clips::Cmd) -> Result<(), String> {
        if !self.is_running() {
            return Err("Turn the mixer on first, then play clips.".into());
        }
        let mut q = self.ctl.clips.lock().unwrap_or_else(|e| e.into_inner());
        while q.len() > 256 {
            // A let-go must survive an over-full queue, or a Gate clip sticks:
            // drop the oldest ordinary command first, releases and stops last.
            let drop_at = q
                .iter()
                .position(|c| !matches!(c, crate::clips::Cmd::Release { .. } | crate::clips::Cmd::Stop { .. } | crate::clips::Cmd::StopAll))
                .unwrap_or(0);
            q.remove(drop_at);
        }
        q.push(cmd);
        Ok(())
    }

    /// Start or stop writing the armed strips to files.
    pub fn set_recording(&self, on: bool) -> Result<(), String> {
        if on && !self.is_running() {
            return Err("Turn the mixer on first, then record.".into());
        }
        self.ctl.recording.store(on, Ordering::SeqCst);
        applog::info("recording", if on { "recording started" } else { "recording stopped" });
        Ok(())
    }

    pub fn recording(&self) -> bool {
        self.ctl.recording.load(Ordering::SeqCst)
    }

    pub fn status(&self) -> Status {
        let running = self.is_running();
        let since_s = {
            let run = self.run.lock().unwrap_or_else(|e| e.into_inner());
            run.as_ref().filter(|_| running).map(|r| r.started.elapsed().as_secs()).unwrap_or(0)
        };
        Status {
            running,
            since_s,
            error: self.shared.error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            live: self.live_snapshot(),
        }
    }

    /// The mix thread publishes meters every 40 ms, so refreshing the
    /// snapshot oftener than that only re-clones the same `Live`. Serve
    /// the cached `Arc` inside that window; past it, refresh under
    /// `try_lock` only, so a poll never blocks behind the publish swap
    /// (and the mix thread's `try_lock` publish never waits on a poll's
    /// long clone). On contention the last snapshot is served and the
    /// next poll retries.
    fn live_snapshot(&self) -> Arc<Live> {
        {
            let c = self.live_cache.lock().unwrap_or_else(|e| e.into_inner());
            if c.0.elapsed() < Duration::from_millis(40) {
                return c.1.clone();
            }
        }
        if let Ok(g) = self.ctl.live.try_lock() {
            let snap = Arc::new(g.clone());
            drop(g);
            if let Ok(mut c) = self.live_cache.try_lock() {
                *c = (Instant::now(), snap.clone());
            }
            snap
        } else {
            self.live_cache.lock().unwrap_or_else(|e| e.into_inner()).1.clone()
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Status polls serve the cached snapshot inside the publish window
    /// and refresh it (one clone, under try_lock) once the window passes.
    #[test]
    fn status_live_is_shared_and_refreshes_after_the_window() {
        let eng = Engine::new(crate::fx::Bank::new(crate::fx::seed(), None));
        let first = eng.status().live;
        assert_eq!(first.clock, "", "starts from the default snapshot");

        *eng.ctl.live.lock().unwrap_or_else(|e| e.into_inner()) = Live { clock: "dev".into(), ..Live::default() };
        // Pin the publish window to now, so the inside-the-window assert
        // below does not race the 40 ms window when the test thread is
        // starved under parallel load.
        eng.live_cache.lock().unwrap_or_else(|e| e.into_inner()).0 = Instant::now();
        let again = eng.status().live;
        assert!(Arc::ptr_eq(&first, &again), "inside the window the same Arc is served, no re-clone");
        assert_eq!(again.clock, "", "the cached snapshot is unchanged inside the window");

        eng.live_cache.lock().unwrap_or_else(|e| e.into_inner()).0 = Instant::now() - Duration::from_secs(1);
        let refreshed = eng.status().live;
        assert_eq!(refreshed.clock, "dev", "past the window the published Live is picked up");
        assert!(!Arc::ptr_eq(&first, &refreshed), "the refresh is a new snapshot");

        drop(eng);
    }
}
