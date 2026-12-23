//! Opens and closes sound devices away from the mix thread.
//!
//! Opening a Windows device takes tens to hundreds of milliseconds and loading
//! an ASIO driver can take seconds; on the mix thread every other sound stopped
//! meanwhile. The mix thread now asks here and carries on, and swaps the opened
//! port in when it lands. Closing goes the same way, and in order, so a device
//! is always let go before it is opened again.

use super::*;
use etcher_devhost::Kind as Side;
use std::sync::mpsc;
use std::thread::JoinHandle;

/// An opened port on its way between threads.
struct Handed<T>(T);
// SAFETY: every port holds COM clients made in the multithreaded apartment
// (`wasapi::init_com`), which any thread of that apartment may use, or plain
// shared memory. Only one thread ever holds a port at a time.
unsafe impl<T> std::marker::Send for Handed<T> {}

type InGot = Result<(Cap, String, bool), String>;
type OutGot = Result<(String, Ren), String>;

enum Job {
    In { key: String, id: u64, spec: SourceSpec, outs: Vec<String> },
    Out { key: String, id: u64, want: String },
    /// The name of Windows' default playing device.
    Default,
    LetIn(Handed<Cap>),
    LetOut(Handed<Ren>),
    Quit,
}

pub(super) enum Landed {
    In { key: String, id: u64, got: InGot },
    Out { key: String, id: u64, got: OutGot },
    Default(Option<String>),
}

/// The way to the helper threads: one for Windows devices, one for the ASIO
/// driver, so a driver that takes its time holds up nothing else.
#[derive(Clone)]
pub(super) struct Lanes {
    windows: mpsc::Sender<Job>,
    asio: mpsc::Sender<Job>,
}

impl Lanes {
    pub(super) fn let_in(&self, c: Cap) {
        let lane = if c.is_asio() { &self.asio } else { &self.windows };
        let _ = lane.send(Job::LetIn(Handed(c)));
    }

    pub(super) fn let_out(&self, r: Ren) {
        let lane = if matches!(r, Ren::Asio(_)) { &self.asio } else { &self.windows };
        let _ = lane.send(Job::LetOut(Handed(r)));
    }
}

pub(super) struct Opener {
    pub(super) lanes: Lanes,
    landed: mpsc::Receiver<Handed<Landed>>,
    threads: Vec<JoinHandle<()>>,
    next: u64,
}

impl Opener {
    pub(super) fn start() -> Self {
        let (back, landed) = mpsc::channel();
        let mut threads = Vec::new();
        let mut lane = |name: &str| {
            let (tx, rx) = mpsc::channel();
            let back = back.clone();
            threads.extend(std::thread::Builder::new().name(name.into()).spawn(move || run(rx, back)).ok());
            tx
        };
        let lanes = Lanes { windows: lane("etcher-open"), asio: lane("etcher-open-asio") };
        Opener { lanes, landed, threads, next: 0 }
    }

    /// Ask for an input; the number names this request when it lands.
    pub(super) fn open_in(&mut self, key: &str, spec: &SourceSpec, outs: &[String]) -> u64 {
        self.next += 1;
        let lane = match spec {
            SourceSpec::Device { device } if asio::is_asio(device) => &self.lanes.asio,
            _ => &self.lanes.windows,
        };
        let _ = lane.send(Job::In { key: key.into(), id: self.next, spec: spec.clone(), outs: outs.to_vec() });
        self.next
    }

    pub(super) fn open_out(&mut self, key: &str, want: &str) -> u64 {
        self.next += 1;
        let lane = if asio::is_asio(want) { &self.lanes.asio } else { &self.lanes.windows };
        let _ = lane.send(Job::Out { key: key.into(), id: self.next, want: want.into() });
        self.next
    }

    pub(super) fn ask_default(&self) {
        let _ = self.lanes.windows.send(Job::Default);
    }

    /// The next finished request, if any. Never waits.
    pub(super) fn landed(&self) -> Option<Landed> {
        self.landed.try_recv().ok().map(|h| h.0)
    }
}

impl Drop for Opener {
    fn drop(&mut self) {
        let _ = self.lanes.windows.send(Job::Quit);
        let _ = self.lanes.asio.send(Job::Quit);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn run(jobs: mpsc::Receiver<Job>, back: mpsc::Sender<Handed<Landed>>) {
    wasapi::init_com();
    while let Ok(job) = jobs.recv() {
        let done = match job {
            Job::In { key, id, spec, outs } => Landed::In { key, id, got: open_source(&spec, &outs) },
            Job::Out { key, id, want } => Landed::Out { key, id, got: open_port(&want) },
            Job::Default => Landed::Default(wasapi::default_device(Flow::Render).map(|(ep, _)| ep.name).ok()),
            Job::LetIn(c) => {
                c.0.stop();
                continue;
            }
            Job::LetOut(r) => {
                r.0.stop();
                continue;
            }
            Job::Quit => return,
        };
        if back.send(Handed(done)).is_err() {
            return;
        }
    }
}

/// Find and start what a track listens to: the port, its endpoint's name and
/// whether it is a playing device being listened to.
pub(super) fn open_source(spec: &SourceSpec, outputs: &[String]) -> InGot {
    match spec {
        SourceSpec::Device { device } if device.starts_with("etcher:") => {
            let own = own::id(&device["etcher:".len()..], Side::Playback).and_then(|id| Some((id, own::Listen::open(id).ok()?)));
            if let Some((id, own)) = own {
                let name = own::name(id, Side::Playback);
                if loops_back(&name, true, outputs) {
                    return Err(format!("Etcher already plays into {}, so listening to it would echo", router::short(&name)));
                }
                return Ok((Cap::Own(own), name, true));
            }
            vdev::resolve(&device["etcher:".len()..], Kind::Output).and_then(|ep| {
                if loops_back(&ep.name, true, outputs) {
                    return Err(format!("Etcher already plays into {}, so listening to it would echo", ep.desc));
                }
                let cap = wasapi::device_by_id(&ep.id).and_then(|d| wasapi::open_etcher_loopback(&d)).map_err(|e| e.to_string())?;
                Ok((Cap::Wasapi(cap), ep.name, true))
            })
        }
        SourceSpec::Device { device } if asio::is_asio(device) => asio::open_input(device).map(|p| {
            let name = p.name.clone();
            (Cap::Asio(p), name, false)
        }),
        SourceSpec::Device { device } => match wasapi::find_device(device, Flow::Render) {
            Ok((ep, dev)) => {
                if loops_back(&ep.name, true, outputs) {
                    Err(format!("Etcher plays into {}, so listening to it would echo forever", router::short(&ep.name)))
                } else {
                    wasapi::open_device_loopback(&dev).map(|c| (Cap::Wasapi(c), ep.name, true)).map_err(|e| e.to_string())
                }
            }
            // An ambiguous playing name must not fall through to a
            // capture guess with the same name.
            Err(e) if e.to_string().contains("matches more than one") => Err(e.to_string()),
            Err(_) => match wasapi::find_device(device, Flow::Capture) {
                Ok((ep, dev)) => {
                    if loops_back(&ep.name, false, outputs) {
                        Err(format!("Etcher plays into the other end of {}, so it would echo forever", router::short(&ep.name)))
                    } else {
                        wasapi::open_capture(&dev).map(|c| (Cap::Wasapi(c), ep.name, false)).map_err(|e| e.to_string())
                    }
                }
                Err(_) => Err(format!("No device called \"{device}\"")),
            },
        },
        SourceSpec::Process { process } => match procs::pid_of(process) {
            Some(pid) => wasapi::open_process_loopback(pid).map(|c| (Cap::Wasapi(c), String::new(), false)).map_err(|e| e.to_string()),
            None => Err(format!("{} isn't open", procs::friendly(process))),
        },
    }
}

/// Find and start a playing device, by its bare name.
pub(super) fn open_port(want: &str) -> OutGot {
    #[cfg(test)]
    if let Some(t) = bench::TestPort::open(want) {
        return t;
    }
    if let Some(key) = want.strip_prefix("etcher:") {
        if let Some((id, own)) = own::id(key, Side::Recording).and_then(|id| Some((id, own::Feed::open(id).ok()?))) {
            return Ok((own::name(id, Side::Recording), Ren::Own(own)));
        }
        vdev::resolve(key, Kind::Input).and_then(|ep| {
            let n = ep.slot.map(|s| s.n).ok_or("This Etcher device has no number")?;
            Ok((ep.name, Ren::Ring(crate::ringfeed::RingFeed::open(n)?)))
        })
    } else if let Some(n) = vdev::parse_slot(want.split(" (").next().unwrap_or(want)).filter(|s| s.kind != Kind::Output).map(|s| s.n) {
        // "Etcher Feed N" (older setups) and "Etcher Virtual Input N" both mean Input N's ring.
        crate::ringfeed::RingFeed::open(n).map(|f| (vdev::canonical(vdev::Slot { kind: Kind::Input, n }), Ren::Ring(f)))
    } else if asio::is_asio(want) {
        asio::open_output(want).map(|p| (p.name.clone(), Ren::Asio(p)))
    } else {
        let found = if want.eq_ignore_ascii_case("default") {
            wasapi::default_device(Flow::Render).map_err(|_| "No default playing device".to_string())
        } else {
            wasapi::find_device(want, Flow::Render).map_err(|e| e.to_string())
        };
        found.and_then(|(ep, dev)| wasapi::open_render(&dev).map(|r| (ep.name, Ren::Wasapi(r))).map_err(|e| e.to_string()))
    }
}
