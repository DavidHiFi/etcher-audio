//! Looks for devices and apps that are not there yet, away from the mix thread.
//!
//! Finding a device means reading `devices.json` and walking every Windows
//! sound endpoint, and finding an app means walking every process. Each can
//! take tens of milliseconds, far longer than one audio block, so doing it on
//! the mix thread for a missing device made a click every retry. The mix thread
//! now only asks this helper (never waiting on it) and opens a device once the
//! helper has seen it.

use crate::router::SourceSpec;
use crate::vdev::{self, Kind};
use crate::{asio, own, procs, wasapi};
use etcher_devhost::Kind as Side;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often the helper looks again.
const EVERY: Duration = Duration::from_millis(500);
/// A need nobody asked about for this long is dropped (the track went away).
const FORGET: Duration = Duration::from_secs(15);

/// One thing the mixer is waiting for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Need {
    /// An Etcher virtual output, listened to by a track ("etcher:<key>").
    VirtualOut(String),
    /// An Etcher virtual input, played into ("etcher:<key>").
    VirtualIn(String),
    /// A Windows device listened to: a playing device (loopback) or a recording one.
    Listen(String),
    /// A Windows playing device played into.
    Play(String),
    /// An app, listened to on its own.
    App(String),
}

impl Need {
    /// What a track listens to, or None when opening it is quick and needs no helper.
    pub fn for_source(spec: &SourceSpec) -> Option<Need> {
        match spec {
            SourceSpec::Device { device } if device.starts_with("etcher:") => Some(Need::VirtualOut(device["etcher:".len()..].to_string())),
            SourceSpec::Device { device } if asio::is_asio(device) => None,
            SourceSpec::Device { device } => Some(Need::Listen(device.clone())),
            SourceSpec::Process { process } => Some(Need::App(process.clone())),
        }
    }

    /// What an output plays into (already stripped of "device:"), or None when opening is quick.
    pub fn for_output(want: &str) -> Option<Need> {
        if let Some(key) = want.strip_prefix("etcher:") {
            return Some(Need::VirtualIn(key.to_string()));
        }
        if asio::is_asio(want) || want.eq_ignore_ascii_case("default") || vdev::parse_slot(want.split(" (").next().unwrap_or(want)).is_some() {
            return None;
        }
        #[cfg(test)]
        if want.starts_with("test-slow:") {
            return None;
        }
        Some(Need::Play(want.to_string()))
    }

    /// What the track or output shows while it waits.
    pub fn missing(&self) -> String {
        match self {
            Need::VirtualOut(_) | Need::VirtualIn(_) => "Its Windows device isn't there. Etcher's device helper may be off.".into(),
            Need::Listen(d) => format!("No device called \"{d}\""),
            Need::Play(d) => format!("No playing device called \"{d}\""),
            Need::App(p) => format!("{} isn't open", procs::friendly(p)),
        }
    }

    fn present(&self) -> bool {
        match self {
            Need::VirtualOut(k) => own::exists(k, Side::Playback) || vdev::resolve(k, Kind::Output).is_ok(),
            Need::VirtualIn(k) => own::exists(k, Side::Recording) || vdev::resolve(k, Kind::Input).is_ok(),
            Need::Listen(d) => wasapi::find_device(d, wasapi::Flow::Render).is_ok() || wasapi::find_device(d, wasapi::Flow::Capture).is_ok(),
            Need::Play(d) => wasapi::find_device(d, wasapi::Flow::Render).is_ok(),
            Need::App(p) => procs::pid_of(p).is_some(),
        }
    }
}

/// What the helper has found for one need: None until it has looked once.
struct Seen {
    here: Option<bool>,
    asked: Instant,
}

struct Inner {
    seen: Mutex<HashMap<Need, Seen>>,
    stop: AtomicBool,
}

/// The helper thread. Stops when dropped.
pub struct Probe {
    inner: Arc<Inner>,
    handle: Option<JoinHandle<()>>,
}

impl Probe {
    pub fn start() -> Self {
        let inner = Arc::new(Inner { seen: Mutex::new(HashMap::new()), stop: AtomicBool::new(false) });
        let me = Arc::clone(&inner);
        let handle = std::thread::Builder::new().name("etcher-probe".into()).spawn(move || run(&me)).ok();
        Probe { inner, handle }
    }

    /// Whether the need is there: Some(true) open it now, Some(false) still missing,
    /// None not looked at yet. Never waits, so it is safe on the mix thread.
    pub fn check(&self, need: &Need) -> Option<bool> {
        let Ok(mut m) = self.inner.seen.try_lock() else { return None };
        let now = Instant::now();
        match m.get_mut(need) {
            Some(s) => {
                s.asked = now;
                s.here
            }
            None => {
                m.insert(need.clone(), Seen { here: None, asked: now });
                None
            }
        }
    }

    /// The mixer tried to open it: look afresh before saying it is there again,
    /// so a device that is listed but will not open is not tried every block.
    pub fn tried(&self, need: &Need) {
        if let Ok(mut m) = self.inner.seen.try_lock() {
            if let Some(s) = m.get_mut(need) {
                s.here = None;
            }
        }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

fn run(inner: &Inner) {
    wasapi::init_com();
    while !inner.stop.load(Ordering::Relaxed) {
        let wanted: Vec<Need> = {
            let mut m = inner.seen.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            m.retain(|_, s| now.duration_since(s.asked) < FORGET);
            m.iter().filter(|(_, s)| s.here != Some(true)).map(|(n, _)| n.clone()).collect()
        };
        for need in wanted {
            if inner.stop.load(Ordering::Relaxed) {
                return;
            }
            let here = need.present();
            let mut m = inner.seen.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(s) = m.get_mut(&need) {
                s.here = Some(here);
            }
        }
        std::thread::park_timeout(EVERY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_ports_need_no_helper_and_slow_ones_do() {
        let dev = |d: &str| SourceSpec::Device { device: d.into() };
        assert_eq!(Need::for_source(&dev("asio:VB-Matrix VASIO-32")), None);
        assert_eq!(Need::for_source(&dev("etcher:t1:from")), Some(Need::VirtualOut("t1:from".into())));
        assert_eq!(Need::for_source(&dev("Speakers")), Some(Need::Listen("Speakers".into())));
        assert_eq!(Need::for_source(&SourceSpec::Process { process: "discord.exe".into() }), Some(Need::App("discord.exe".into())));
        assert_eq!(Need::for_output("asio:VB-Matrix VASIO-32 1/2"), None);
        assert_eq!(Need::for_output("default"), None);
        assert_eq!(Need::for_output("Etcher Feed 3"), None);
        assert_eq!(Need::for_output("etcher:a-game:to"), Some(Need::VirtualIn("a-game:to".into())));
        assert_eq!(Need::for_output("Headphones"), Some(Need::Play("Headphones".into())));
    }

    #[test]
    fn the_mix_thread_never_waits_and_hears_back() {
        let p = Probe::start();
        let need = Need::App("no-such-app-etcher-test.exe".into());
        let t = Instant::now();
        assert_eq!(p.check(&need), None, "the first ask only queues it");
        assert!(t.elapsed() < Duration::from_millis(5), "asking must not wait on the lookup");
        let until = Instant::now() + Duration::from_secs(5);
        let mut got = None;
        while Instant::now() < until {
            got = p.check(&need);
            if got.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(got, Some(false), "the helper looked and found nothing");
    }
}
