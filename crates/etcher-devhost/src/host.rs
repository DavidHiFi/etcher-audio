//! Keeps Windows' devices the same as the stored list, and answers the interface.

use crate::driver::{self, State};
use crate::endpoints::{self, Defaults};
use crate::http::{Reply, Request};
use crate::ring::{self, CHANNELS, RATE};
use crate::sound::Sound;
use crate::store::{Device, Store};
use crate::usb::uac2::{Uac2Config, Uac2Device};
use crate::usb::Server;
use crate::{programs, win, Kind};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How often everything is looked over when nothing has changed, and while something is still on its way.
const IDLE: Duration = Duration::from_secs(2);
const BUSY: Duration = Duration::from_millis(200);
const DRIVER_CHECK: Duration = Duration::from_secs(10);
const STEER: Duration = Duration::from_millis(500);
/// How long after a new device appears Windows may still make it the default by itself.
const SETTLE: Duration = Duration::from_secs(3);

/// A device being served to Windows.
struct Live {
    kind: Kind,
    usb: (u16, u16),
    serial: String,
    busid: String,
    sound: Arc<Sound>,
    endpoint: Option<String>,
    /// The name and settings Windows has been given.
    named: Option<String>,
    error: Option<String>,
    attached_at: Option<Instant>,
    try_at: Instant,
    wait: Duration,
}

impl Live {
    fn attached(&self) -> bool {
        self.sound.attached.load(Acquire)
    }

    fn failed(&mut self, error: String) {
        if self.error.as_ref() != Some(&error) {
            crate::log!("{}: {error}", self.serial);
        }
        self.error = Some(error);
        self.try_at = Instant::now() + self.wait;
        self.wait = (self.wait * 2).min(Duration::from_secs(30));
    }

    fn worked(&mut self) {
        (self.error, self.wait) = (None, Duration::from_secs(1));
    }
}

struct Driver {
    state: State,
    /// "installing" or "removing"
    job: Option<&'static str>,
    error: Option<String>,
}

pub struct Host {
    store: Mutex<Store>,
    live: Mutex<BTreeMap<String, Live>>,
    driver: Mutex<Driver>,
    server: Server,
    allow_live: bool,
    stopping: AtomicBool,
    wake: (Mutex<bool>, Condvar),
}

impl Host {
    pub fn new(store: Store, allow_live: bool) -> Result<Arc<Host>, String> {
        Ok(Arc::new(Host {
            store: Mutex::new(store),
            live: Default::default(),
            driver: Mutex::new(Driver { state: driver::check(), job: None, error: None }),
            server: Server::start(0).map_err(|e| format!("The USB server did not start: {e}"))?,
            allow_live,
            stopping: false.into(),
            wake: Default::default(),
        }))
    }

    /// Runs until [`Host::stop`].
    pub fn run(self: &Arc<Self>) {
        let steering = {
            let host = self.clone();
            std::thread::spawn(move || {
                while !host.stopping.load(Acquire) {
                    std::thread::sleep(STEER);
                    let sounds: Vec<_> = host.live.lock().unwrap().values().map(|l| l.sound.clone()).collect();
                    sounds.iter().for_each(|s| s.steer(STEER.as_secs_f64()));
                }
            })
        };
        win::init_com();
        let mut supervisor = Supervisor { host: self.clone(), next_bus: 1, driver_check: Instant::now(), guard: None };
        while !self.stopping.load(Acquire) {
            let pause = supervisor.step();
            let mut woken = self.wake.0.lock().unwrap();
            if !*woken {
                woken = self.wake.1.wait_timeout(woken, pause).unwrap().0;
            }
            *woken = false;
        }
        for (_, live) in std::mem::take(&mut *self.live.lock().unwrap()) {
            self.server.remove(&live.busid);
        }
        let _ = steering.join();
    }

    fn wake(&self) {
        *self.wake.0.lock().unwrap() = true;
        self.wake.1.notify_all();
    }

    pub fn stop(&self) {
        self.stopping.store(true, Release);
        self.wake();
    }

    pub fn answer(self: &Arc<Self>, request: Request) -> Reply {
        let wrong = |error: String| (400, error);
        let text = |name: &str| request.body[name].as_str().unwrap_or_default();
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/state") => {}
            ("POST", "/device") => {
                let kind = serde_json::from_value(request.body["kind"].clone())
                    .map_err(|_| wrong("The kind is playback or recording".into()))?;
                self.store.lock().unwrap().put(text("id"), text("name"), kind).map_err(wrong)?;
                self.wake();
            }
            ("POST", "/device/remove") => {
                self.store.lock().unwrap().remove(text("id")).map_err(|error| (404, error))?;
                self.wake();
            }
            ("GET", "/programs") => return self.programs(),
            ("POST", "/program") => {
                self.choose(text("exe"), text("direction"), &request.body["device_id"])?;
                return self.programs();
            }
            ("POST", "/setup") => self.driver_job("installing")?,
            ("POST", "/setup/remove") => self.driver_job("removing")?,
            ("POST", "/stop") => {
                win::set_stopped(true);
                self.stop()
            }
            _ => return Err((404, "There is nothing here".into())),
        }
        Ok(self.state())
    }

    pub fn state(&self) -> Value {
        let stored: Vec<Device> = self.store.lock().unwrap().present().cloned().collect();
        let live = self.live.lock().unwrap();
        let devices: Vec<Value> = stored
            .iter()
            .map(|d| {
                let l = live.get(&d.id).filter(|l| l.kind == d.kind);
                let counters = l.map(|l| l.sound.ring.counters()).unwrap_or_default();
                json!({
                    "id": d.id,
                    "name": d.name,
                    "kind": d.kind,
                    "attached": l.is_some_and(|l| l.attached() && l.endpoint.is_some()),
                    "endpoint_id": l.and_then(|l| l.endpoint.as_deref()).unwrap_or_default(),
                    "channels": CHANNELS,
                    "rate": RATE,
                    "xruns": counters.underruns + counters.skips,
                    "underruns": counters.underruns,
                    "overruns": counters.skips,
                    "dropped_frames": counters.dropped,
                    "margin_ms": counters.margin as f64 * 1000.0 / RATE as f64,
                    "running": l.is_some_and(|l| l.sound.running.load(Acquire)),
                    "clock_ppm": l.map_or(0.0, |l| l.sound.clock.ppm()),
                    "ring": ring::name(&d.id, d.kind),
                    "error": l.and_then(|l| l.error.as_deref()),
                })
            })
            .collect();
        drop(live);
        let driver = self.driver.lock().unwrap();
        json!({ "driver": driver.state, "setup": driver.job, "error": driver.error, "devices": devices })
    }

    fn programs(&self) -> Reply {
        let ours: BTreeMap<String, String> = {
            let live = self.live.lock().unwrap();
            live.iter().filter_map(|(id, l)| Some((l.endpoint.as_ref()?.to_lowercase(), id.clone()))).collect()
        };
        let programs = programs::list(|endpoint| ours.get(&endpoint.to_lowercase()).cloned());
        programs.map(|p| json!(p)).map_err(|e| (500, format!("Windows did not list the programs: {}", e.message())))
    }

    fn choose(&self, exe: &str, direction: &str, device: &Value) -> Result<(), (u16, String)> {
        let wrong = |error: &str| (400, error.to_owned());
        let playback = match direction {
            "output" => true,
            "input" => false,
            _ => return Err(wrong("The direction is output or input")),
        };
        let endpoint = match device {
            Value::Null => None,
            Value::String(id) => Some(self.endpoint_for(id, playback)?),
            _ => return Err(wrong("The device is an id or null")),
        };
        programs::choose(exe, playback, endpoint.as_deref(), self.allow_live).map_err(|error| (409, error))
    }

    /// Takes the id of one of our devices, or Windows' own id for any other.
    fn endpoint_for(&self, id: &str, playback: bool) -> Result<String, (u16, String)> {
        let side = || (400, format!("That device cannot be a program's {}", if playback { "output" } else { "input" }));
        if self.store.lock().unwrap().present().any(|d| d.id == id) {
            let live = self.live.lock().unwrap();
            return match live.get(id) {
                Some(l) if (l.kind == Kind::Playback) != playback => Err(side()),
                Some(Live { endpoint: Some(endpoint), .. }) => Ok(endpoint.clone()),
                _ => Err((409, "Windows does not have that device yet".into())),
            };
        }
        match id {
            _ if id.starts_with(if playback { "{0.0.0." } else { "{0.0.1." }) => Ok(id.to_owned()),
            _ if id.starts_with("{0.0.") => Err(side()),
            _ => Err((404, "There is no such device".into())),
        }
    }

    /// Installs or removes the driver on a thread of its own; `/state` tells how it goes.
    fn driver_job(self: &Arc<Self>, job: &'static str) -> Result<(), (u16, String)> {
        win::may_change_windows(self.allow_live).map_err(|error| (403, error))?;
        let mut driver = self.driver.lock().unwrap();
        if driver.job.is_some() {
            return Err((409, "The driver is already being changed".into()));
        }
        if job == "installing" && driver.state == State::Ready {
            return Ok(());
        }
        (driver.job, driver.error) = (Some(job), None);
        drop(driver);
        self.wake();
        let host = self.clone();
        std::thread::spawn(move || {
            let result = if job == "installing" { driver::setup(host.allow_live) } else { host.remove_driver() };
            let mut driver = host.driver.lock().unwrap();
            driver.job = None;
            match result {
                Ok(state) => driver.state = state,
                Err(error) => {
                    crate::log!("{job} the driver failed: {error}");
                    driver.error = Some(error);
                }
            }
            drop(driver);
            host.wake();
        });
        Ok(())
    }

    fn remove_driver(&self) -> Result<State, String> {
        // the supervisor unplugs everything while this runs
        let end = Instant::now() + Duration::from_secs(10);
        while !self.live.lock().unwrap().is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_secs(1));
        let ids = self.store.lock().unwrap().usb_ids();
        let state = driver::remove(&ids, self.allow_live)?;
        self.store.lock().unwrap().forget_seen()?;
        Ok(state)
    }
}

/// The thread that plugs in, names and unplugs.
struct Supervisor {
    host: Arc<Host>,
    next_bus: u32,
    driver_check: Instant,
    guard: Option<Guard>,
}

/// Windows likes to make a brand new device the default. This puts the old choice back.
struct Guard {
    before: Defaults,
    new: Vec<String>,
    until: Instant,
}

impl Supervisor {
    fn step(&mut self) -> Duration {
        let host = self.host.clone();
        let removing = host.driver.lock().unwrap().job == Some("removing");
        let wanted: Vec<Device> =
            if removing { vec![] } else { host.store.lock().unwrap().present().cloned().collect() };
        self.serve(&wanted);
        if !self.driver_ready() {
            return IDLE;
        }
        for device in &wanted {
            // something newer to do comes first: a removed device must not wait for ten others to be plugged in
            if *host.wake.0.lock().unwrap() || host.stopping.load(Acquire) {
                return Duration::ZERO;
            }
            self.attach(device);
        }
        let unsettled = self.settle(&wanted);
        self.keep_defaults();
        if unsettled || self.guard.is_some() { BUSY } else { IDLE }
    }

    /// Makes the served devices match the list.
    fn serve(&mut self, wanted: &[Device]) {
        let mut live = self.host.live.lock().unwrap();
        live.retain(|id, l| {
            let keep = wanted.iter().any(|d| &d.id == id && d.kind == l.kind);
            if !keep {
                crate::log!("{} unplugged", l.serial);
                self.host.server.remove(&l.busid);
            }
            keep
        });
        for device in wanted {
            if live.contains_key(&device.id) {
                continue;
            }
            match self.host.build(device, self.next_bus) {
                Ok(l) => {
                    self.next_bus += 1;
                    live.insert(device.id.clone(), l);
                }
                Err(error) => crate::log!("{:?} cannot be served: {error}", device.kind),
            }
        }
    }

    fn driver_ready(&mut self) -> bool {
        let (state, job) = {
            let driver = self.host.driver.lock().unwrap();
            (driver.state, driver.job)
        };
        if job.is_some() || win::may_change_windows(self.host.allow_live).is_err() {
            return false;
        }
        if state != State::Ready && Instant::now() >= self.driver_check {
            self.driver_check = Instant::now() + DRIVER_CHECK;
            let now = driver::check();
            self.host.driver.lock().unwrap().state = now;
            return now == State::Ready;
        }
        state == State::Ready
    }

    fn attach(&mut self, device: &Device) {
        let host = self.host.clone();
        let busid = {
            let mut live = host.live.lock().unwrap();
            let Some(l) = live.get_mut(&device.id) else { return };
            if l.attached() {
                return;
            }
            if l.attached_at.take().is_some() {
                // it was there and went: unplugged by the driver, or by someone using its own window
                crate::log!("{} went away", l.serial);
                (l.endpoint, l.named) = (None, None);
                l.failed("Windows let go of the device".into());
            }
            if Instant::now() < l.try_at {
                return;
            }
            l.busid.clone()
        };
        if !device.seen && self.guard.is_none() {
            let before = Defaults::now();
            self.guard = before.ok().map(|before| Guard { before, new: vec![], until: Instant::now() + SETTLE * 5 });
        }
        let result = driver::attach(host.server.port(), &busid, host.allow_live);
        let mut live = host.live.lock().unwrap();
        let Some(l) = live.get_mut(&device.id) else { return };
        match result {
            Ok(()) => {
                crate::log!("{} plugged in as {busid}", l.serial);
                l.attached_at = Some(Instant::now());
                l.try_at = Instant::now();
            }
            Err(error) => {
                l.failed(error);
                drop(live);
                host.driver.lock().unwrap().state = driver::check();
            }
        }
    }

    /// Finds the new devices in Windows' sound settings and gives them their names. True while one is missing.
    fn settle(&mut self, wanted: &[Device]) -> bool {
        let host = self.host.clone();
        let needs = |l: &Live, d: &Device| l.attached() && (l.endpoint.is_none() || l.named.as_ref() != Some(&d.name));
        let due = |l: &Live, d: &Device| needs(l, d) && Instant::now() >= l.try_at;
        if !wanted.iter().any(|d| host.live.lock().unwrap().get(&d.id).is_some_and(|l| due(l, d))) {
            return false;
        }
        let found = endpoints::ours().unwrap_or_else(|error| {
            crate::log!("Windows did not list its devices: {error}");
            vec![]
        });
        let mut unsettled = false;
        for device in wanted {
            let mut live = host.live.lock().unwrap();
            let Some(l) = live.get_mut(&device.id).filter(|l| due(l, device)) else { continue };
            let Some(e) = found.iter().find(|e| e.serial == l.serial && (e.vendor, e.product) == l.usb) else {
                unsettled = true;
                if l.attached_at.is_some_and(|at| at.elapsed() > Duration::from_secs(15)) {
                    l.failed("Windows has not shown the device yet".into());
                }
                continue;
            };
            drop(live);
            let result = self.dress(device, e);
            let mut live = host.live.lock().unwrap();
            let Some(l) = live.get_mut(&device.id) else { continue };
            l.endpoint = Some(e.id.clone());
            match result {
                Ok(()) => {
                    l.named = Some(device.name.clone());
                    l.worked();
                }
                Err(error) => l.failed(format!("Windows did not take the device's settings: {error}")),
            }
        }
        unsettled
    }

    fn dress(&mut self, device: &Device, endpoint: &endpoints::Endpoint) -> Result<(), String> {
        let at = |what: &'static str| move |e: windows::core::Error| format!("{what}: {}", e.message());
        if endpoint.name != device.name {
            endpoint.rename(&device.name).map_err(at("name"))?;
        }
        // Only looks: "Music (Etcher 2D19)" instead of "Music (Etcher)". Windows may refuse it.
        if endpoint.maker != endpoints::MAKER {
            if let Err(error) = endpoint.set_maker() {
                crate::log!("{}: Windows kept its own maker name: {error}", device.name);
            }
        }
        if !endpoint.effects_are_off() {
            endpoint.effects_off().map_err(at("sound effects"))?;
        }
        if !device.seen {
            endpoint.full_volume().map_err(at("volume"))?;
            if let Some(guard) = &mut self.guard {
                guard.new.push(endpoint.id.clone());
                guard.until = Instant::now() + SETTLE;
            }
            if let Err(error) = self.host.store.lock().unwrap().mark_seen(&device.id) {
                crate::log!("{error}");
            }
        }
        Ok(())
    }

    fn keep_defaults(&mut self) {
        let Some(guard) = &self.guard else { return };
        match guard.before.restore_from(&guard.new) {
            Ok(0) => {}
            Ok(n) => crate::log!("put {n} of Windows' default choices back"),
            Err(error) => crate::log!("Windows' default device could not be put back: {error}"),
        }
        if Instant::now() > guard.until {
            self.guard = None;
        }
    }
}

impl Host {
    fn build(&self, device: &Device, bus: u32) -> Result<Live, String> {
        let serial = crate::serial(&device.id, device.kind);
        let sound = Sound::new(&device.id, device.kind).map_err(|e| e.message())?;
        let playback = device.kind == Kind::Playback;
        let channels = CHANNELS as u16;
        let config = Uac2Config {
            vendor_id: device.vendor,
            product_id: device.product,
            bcd_device: 0x0100,
            manufacturer: endpoints::MAKER.into(),
            // Windows numbers devices that share a name, so none do
            product: format!("Etcher {}", &serial[2..6]),
            serial: serial.clone(),
            sample_rate: RATE,
            playback_channels: if playback { channels } else { 0 },
            capture_channels: if playback { 0 } else { channels },
            playback_name: playback.then(|| device.name.clone()),
            capture_name: (!playback).then(|| device.name.clone()),
            capture_connector: false,
        };
        let busid = format!("1-{bus}");
        self.server.add(&busid, Arc::new(Uac2Device::new(config, sound.clone())?), sound.clock());
        Ok(Live {
            kind: device.kind,
            usb: (device.vendor, device.product),
            serial,
            busid,
            sound,
            endpoint: None,
            named: None,
            error: None,
            attached_at: None,
            try_at: Instant::now(),
            wait: Duration::from_secs(1),
        })
    }
}
