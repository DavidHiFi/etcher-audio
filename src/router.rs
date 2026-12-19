//! Route table and engine: sources (a whole playing device, a recording
//! device, or one app) feed destinations (playing devices) through
//! per-destination mixers with gains. One file replaces the old virtual-device
//! wiring.

use crate::fx::{self, Bank, ChainLive};
use crate::procs;
use crate::wasapi::{self, Capture, Endpoint, Flow, Render};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

fn one() -> f32 {
    1.0
}

fn yes() -> bool {
    true
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum SourceSpec {
    Device { device: String },
    Process { process: String },
}

impl SourceSpec {
    pub fn name(&self) -> &str {
        match self {
            SourceSpec::Device { device } => device,
            SourceSpec::Process { process } => process,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            SourceSpec::Device { .. } => "device",
            SourceSpec::Process { .. } => "app",
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct RouteSpec {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    pub from: SourceSpec,
    pub to: String,
    #[serde(default = "one")]
    pub gain: f32,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The effects chain this route runs, by name. Empty runs none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effects: String,
    /// "left" or "right" plays that one input on every side (a mic on input 1
    /// of a two-input interface). Empty plays every input as it comes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub input: String,
    /// Where it sits between the sides: -1.0 is hard left, 0.0 is centre,
    /// 1.0 is hard right.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pan: f32,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

/// Copy one input channel onto every channel, for a mono mic on a stereo device.
pub fn pick_input(buf: &mut [f32], ch: usize, input: &str) {
    let src = match input {
        "left" => 0,
        "right" => 1,
        _ => return,
    };
    if ch < 2 || src >= ch {
        return;
    }
    for fr in buf.chunks_mut(ch) {
        let v = fr[src];
        fr.iter_mut().for_each(|x| *x = v);
    }
}

/// One channel's level in one mix.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct MixSend {
    #[serde(default = "one")]
    pub level: f32,
    #[serde(default = "yes")]
    pub on: bool,
    /// -1.0 hard left to 1.0 hard right, 0.0 centre.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pan: f32,
}

/// A named sound coming in (an app, an input, or everything on an output),
/// with its own icon, colour, effects and a level in each mix.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct Channel {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    pub from: SourceSpec,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub input: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effects: String,
    #[serde(default = "one")]
    pub level: f32,
    #[serde(default)]
    pub muted: bool,
    /// Level in each mix, by mix id. A mix missing here gets none of it.
    #[serde(default)]
    pub sends: BTreeMap<String, MixSend>,
}

/// A named blend of channels that plays on one output, like "Headphones"
/// or "Chat".
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct Mix {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    pub to: String,
    #[serde(default = "one")]
    pub level: f32,
    #[serde(default)]
    pub muted: bool,
    /// The effects chain this mix runs on its blended output, by name — the
    /// return-track treatment, like a headphone correction chain. Empty runs
    /// none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effects: String,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct RouterCfg {
    #[serde(default)]
    pub routes: Vec<RouteSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<Channel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mixes: Vec<Mix>,
}

impl Channel {
    /// What this channel plays into one mix: muted, switched off or missing
    /// sends play at nothing, so a switch never needs a restart.
    pub fn gain_in(&self, m: &Mix) -> Option<f32> {
        let s = self.sends.get(&m.id)?;
        let g = if self.muted || m.muted || !s.on { 0.0 } else { self.level * s.level * m.level };
        Some(g.clamp(0.0, 4.0))
    }
}

pub fn load(path: &str) -> Result<RouterCfg, String> {
    let raw = std::fs::read_to_string(path).map_err(|_| format!("no route file at {path}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("{path} is not valid route JSON: {e}"))
}

/// Write the table atomically: a temp file next to it, then a rename.
pub fn save(path: &str, cfg: &RouterCfg) -> Result<(), String> {
    cfg.check_each()?;
    let body = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())? + "\n";
    let tmp = format!("{path}.tmp");
    std::fs::write(&tmp, body).map_err(|e| format!("cannot write {tmp}: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot replace {path}: {e}"))
}

impl RouterCfg {
    /// The table the engine plays: the hand-made routes, then one route for
    /// every channel in every mix it is sent to. The mixes stay so their
    /// return chains can be found by output.
    pub fn expanded(&self) -> RouterCfg {
        let mut routes = self.routes.clone();
        for c in &self.channels {
            for m in &self.mixes {
                let Some(send) = c.sends.get(&m.id) else { continue };
                // Muted channels, muted mixes and off sends stay in the table
                // at zero gain: the shape holds so unmuting is instant and the
                // mixer keeps every fader.
                let on = !c.muted && !m.muted && send.on;
                routes.push(RouteSpec {
                    label: format!("{} to {}", c.name, m.name),
                    from: c.from.clone(),
                    to: m.to.clone(),
                    gain: if on { (c.level * send.level * m.level).clamp(0.0, 4.0) } else { 0.0 },
                    enabled: true,
                    effects: c.effects.clone(),
                    input: c.input.clone(),
                    pan: send.pan.clamp(-1.0, 1.0),
                });
            }
        }
        RouterCfg { routes, mixes: self.mixes.clone(), ..Default::default() }
    }

    /// Pure checks that need no live system: at least one route, gain range,
    /// non-empty names.
    pub fn check(&self) -> Result<(), String> {
        if self.routes.is_empty() {
            return Err("route file has no routes".into());
        }
        self.check_each()
    }

    /// Channels and mixes: unique ids, names, levels in range, a source and an output.
    pub fn check_mixer(&self) -> Result<(), String> {
        let lv = |v: f32| (0.0..=2.0).contains(&v) && !v.is_nan();
        let mut ids = HashSet::new();
        for m in &self.mixes {
            if m.id.trim().is_empty() || !ids.insert(m.id.as_str()) {
                return Err(format!("mix \"{}\" needs its own id", m.name));
            }
            if m.name.trim().is_empty() {
                return Err("every mix needs a name".into());
            }
            if m.to.trim().is_empty() {
                return Err(format!("mix \"{}\" needs an output", m.name));
            }
            if !lv(m.level) {
                return Err(format!("mix \"{}\": level must be 0-2", m.name));
            }
        }
        let mut cids = HashSet::new();
        for c in &self.channels {
            if c.id.trim().is_empty() || !cids.insert(c.id.as_str()) {
                return Err(format!("channel \"{}\" needs its own id", c.name));
            }
            if c.name.trim().is_empty() {
                return Err("every channel needs a name".into());
            }
            if c.from.name().trim().is_empty() {
                return Err(format!("channel \"{}\" needs something to listen to", c.name));
            }
            if !lv(c.level) || c.sends.values().any(|s| !lv(s.level)) {
                return Err(format!("channel \"{}\": levels must be 0-2", c.name));
            }
        }
        Ok(())
    }

    /// The same checks per route, allowing an empty table (a fresh setup).
    pub fn check_each(&self) -> Result<(), String> {
        self.check_mixer()?;
        for (i, r) in self.routes.iter().enumerate() {
            let n = i + 1;
            if !(0.0..=4.0).contains(&r.gain) || r.gain.is_nan() {
                return Err(format!("route {n}: gain must be 0.0-4.0, got {}", r.gain));
            }
            if !(-1.0..=1.0).contains(&r.pan) || r.pan.is_nan() {
                return Err(format!("route {n}: pan must be -1.0 to 1.0, got {}", r.pan));
            }
            match &r.from {
                SourceSpec::Device { device } if device.trim().is_empty() => {
                    return Err(format!("route {n}: device source needs a name"))
                }
                SourceSpec::Process { process } if process.trim().is_empty() => {
                    return Err(format!("route {n}: app source needs an exe name"))
                }
                _ => {}
            }
            if r.to.trim().is_empty() {
                return Err(format!("route {n}: needs a destination device"));
            }
        }
        Ok(())
    }

    /// Live checks for every route: what would stop it from playing right now.
    /// Returns one entry per route: None when fine, Some(reason) when not.
    pub fn problems(&self, eps: &[Endpoint], running: &[procs::Proc]) -> Vec<Option<String>> {
        self.routes
            .iter()
            .map(|r| {
                let has = |name: &str, flow: Option<Flow>| {
                    let n = name.to_lowercase();
                    eps.iter()
                        .any(|e| flow.map_or(true, |f| e.flow == f) && e.name.to_lowercase().contains(&n))
                };
                match &r.from {
                    SourceSpec::Device { device } if !has(device, None) => {
                        return Some(format!("no device called \"{device}\""))
                    }
                    SourceSpec::Process { process } if procs::root_in(running, process).is_none() => {
                        return Some(format!("{} isn't open", procs::friendly(process)))
                    }
                    _ => {}
                }
                if !has(&r.to, Some(Flow::Render)) {
                    return Some(format!("no playing device called \"{}\"", r.to));
                }
                None
            })
            .collect()
    }

    /// The first live problem, for the command line's all-or-nothing start.
    pub fn validate(&self, eps: &[Endpoint]) -> Result<(), String> {
        let running = procs::list();
        for (r, p) in self.routes.iter().zip(self.problems(eps, &running)) {
            if let (true, Some(p)) = (r.enabled, p) {
                return Err(p);
            }
        }
        Ok(())
    }
}

pub fn pid_of(exe: &str) -> Option<u32> {
    procs::pid_of(exe)
}

/// Live state of one route, published while the engine runs.
#[derive(Clone, Serialize, Default, Debug)]
pub struct RouteLive {
    /// live, waiting, off or error
    pub state: &'static str,
    pub detail: String,
    /// Recent peak after gain, 0.0-1.0+, decaying.
    pub peak: f32,
    /// The route's effects chain meters, when it runs one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fx: Option<ChainLive>,
}

/// Linear resampler for a source whose rate differs from its destination.
pub struct Resampler {
    ratio: f64,
    correction: Option<f64>,
    pos: f64,
    last: Vec<f32>,
}

impl Resampler {
    pub fn new(from: u32, to: u32, ch: usize) -> Self {
        Self {
            ratio: from as f64 / to as f64,
            correction: None,
            pos: 0.0,
            last: vec![0.0; ch],
        }
    }

    /// Slowly follow the fill level of a queue between independent clocks.
    pub fn follow_queue(&mut self, queued: usize, target: usize, frames: usize, rate: u32) {
        let error = (queued as f64 - target as f64) / rate as f64;
        let wanted = (error * 0.12).clamp(-0.003, 0.003);
        let previous = self.correction.unwrap_or(0.0);
        let weight = (frames as f64 / rate as f64).min(1.0);
        if self.correction.is_none() {
            self.pos = self.pos.max(0.0);
        }
        self.correction = Some(previous + weight * (wanted - previous));
    }

    pub fn run(&mut self, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        self.run_into(input, &mut out);
        out
    }

    /// Like `run`, but adds the result to the end of `out`, so a caller that
    /// keeps `out` around never allocates.
    pub fn run_into(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let ch = self.last.len();
        let ratio = self.ratio * (1.0 + self.correction.unwrap_or(0.0));
        if self.correction.is_none() && (ratio - 1.0).abs() < 1e-9 {
            out.extend_from_slice(input);
            if let Some(last) = input.chunks_exact(ch).last() {
                self.last.copy_from_slice(last);
            }
            return;
        }
        let frames = input.len() / ch;
        if frames == 0 {
            return;
        }
        // v[0] is the previous chunk's last frame, v[k+1] is input frame k.
        let at = |k: usize, c: usize| if k == 0 { self.last[c] } else { input[(k - 1) * ch + c] };
        out.reserve(((frames as f64 / ratio) as usize + 2) * ch);
        while if self.correction.is_some() { self.pos < frames as f64 } else { self.pos + 1.0 <= frames as f64 } {
            let i = self.pos.floor() as usize;
            let t = (self.pos - i as f64) as f32;
            for c in 0..ch {
                out.push(at(i, c) * (1.0 - t) + at(i + 1, c) * t);
            }
            self.pos += ratio;
        }
        self.pos -= frames as f64;
        self.last.copy_from_slice(&input[(frames - 1) * ch..frames * ch]);
    }
}

struct Slot {
    idx: usize,
    dest: Option<usize>,
    spec: RouteSpec,
    cap: Option<Capture>,
    rs: Option<Resampler>,
    queue: VecDeque<f32>,
    chain: Option<fx::Chain>,
    meter: f32,
    /// The level being played right now, gliding towards the live one.
    gain: f32,
    /// The balance being played right now, gliding towards the live one.
    pan: f32,
    next_try: Instant,
    state: &'static str,
    detail: String,
}

struct Dest {
    name: String,
    render: Render,
    /// The mix's return chain, run on the blended output before it plays.
    chain: Option<fx::Chain>,
}

const RETRY: Duration = Duration::from_secs(3);

fn open_source(spec: &SourceSpec) -> Result<Capture, String> {
    match spec {
        SourceSpec::Device { device } => {
            // A playing device is captured as loopback; a recording device directly.
            if let Ok((_, dev)) = wasapi::find_device(device, Flow::Render) {
                wasapi::open_device_loopback(&dev).map_err(|e| e.to_string())
            } else {
                let (_, dev) = wasapi::find_device(device, Flow::Capture)
                    .map_err(|_| format!("no device called \"{device}\""))?;
                wasapi::open_capture(&dev).map_err(|e| e.to_string())
            }
        }
        SourceSpec::Process { process } => {
            let pid = procs::pid_of(process)
                .ok_or_else(|| format!("{} isn't open", procs::friendly(process)))?;
            wasapi::open_process_loopback(pid).map_err(|e| e.to_string())
        }
    }
}

pub fn short(name: &str) -> String {
    name.split(" (").next().unwrap_or(name).to_string()
}

/// One live level per route, which the engine reads while it plays.
pub fn gain_cells(cfg: &RouterCfg) -> Vec<AtomicU32> {
    cfg.routes.iter().map(|r| AtomicU32::new(r.gain.to_bits())).collect()
}

/// Run the route table until `stop` is set. Apps that aren't open wait and
/// join when they start; an app that closes waits for its return. Publishes
/// each route's state and level into `live` (one entry per route in `cfg`).
/// `gains` holds each route's level and can change while it plays.
pub fn run_until(
    cfg: &RouterCfg,
    gains: &[AtomicU32],
    stop: &AtomicBool,
    live: &Mutex<Vec<RouteLive>>,
    mix_fx: &Mutex<Vec<ChainLive>>,
    bank: &Bank,
    log: &(dyn Fn(&'static str, String) + Sync),
) -> Result<(), String> {
    wasapi::init_com();
    fx::flush_denormals();
    cfg.check()?;
    if !cfg.routes.iter().any(|r| r.enabled) {
        return Err("every route is switched off".into());
    }

    let mut dests: Vec<Dest> = Vec::new();
    let mut slots: Vec<Slot> = Vec::new();
    let now = Instant::now();
    for (idx, r) in cfg.routes.iter().enumerate() {
        let mut slot = Slot {
            idx,
            dest: None,
            spec: r.clone(),
            cap: None,
            rs: None,
            queue: VecDeque::new(),
            chain: None,
            meter: 0.0,
            gain: r.gain,
            pan: r.pan,
            next_try: now,
            state: "off",
            detail: "Switched off".into(),
        };
        if r.enabled {
            match wasapi::find_device(&r.to, Flow::Render) {
                Ok((ep, dev)) => {
                    let di = match dests.iter().position(|d| d.name == ep.name) {
                        Some(i) => Some(i),
                        None => match wasapi::open_render(&dev) {
                            Ok(render) => {
                                let chain = cfg
                                    .mixes
                                    .iter()
                                    .find(|m| m.to == ep.name && !m.effects.trim().is_empty())
                                    .map(|m| fx::Chain::new(m.effects.trim(), render.rate, render.channels as usize));
                                if let Some(c) = chain.as_ref() {
                                    // found() is false until the chain's first
                                    // sync against the bank, so it is not a
                                    // creation-time check: a missing chain name
                                    // just runs dry, like a route chain.
                                    log("routing", format!("{} runs the \"{}\" chain", short(&ep.name), c.name));
                                }
                                dests.push(Dest { name: ep.name.clone(), render, chain });
                                Some(dests.len() - 1)
                            }
                            Err(e) => {
                                slot.state = "error";
                                slot.detail = format!("can't play to {}: {e}", short(&ep.name));
                                None
                            }
                        },
                    };
                    if di.is_some() {
                        slot.dest = di;
                        slot.state = "waiting";
                        slot.detail = "Starting".into();
                    }
                }
                Err(_) => {
                    slot.state = "error";
                    slot.detail = format!("no playing device called \"{}\"", r.to);
                }
            }
        }
        slots.push(slot);
    }
    if dests.is_empty() {
        let why = slots.iter().find(|s| s.state == "error").map(|s| s.detail.clone());
        return Err(why.unwrap_or_else(|| "no destination could open".into()));
    }
    for d in &dests {
        log("routing", format!("playing to {} ({} ch, {} Hz)", short(&d.name), d.render.channels, d.render.rate));
    }

    // Wake every millisecond-ish: the default 15.6 ms timer is too coarse.
    unsafe {
        windows::Win32::Media::timeBeginPeriod(1);
    }
    let mut last_pub = Instant::now() - Duration::from_secs(1);
    let mut tmp: Vec<f32> = Vec::new();
    let mut mix: Vec<f32> = Vec::new();
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        let now = Instant::now();
        // Open sources that are waiting (app not open yet, or closed).
        for s in slots.iter_mut() {
            let Some(di) = s.dest else { continue };
            if s.cap.is_some() || now < s.next_try {
                continue;
            }
            s.next_try = now + RETRY;
            match open_source(&s.spec.from) {
                Ok(cap) => {
                    let d = &dests[di].render;
                    if wasapi::adapt(&[], cap.channels, d.channels).is_err() {
                        s.state = "error";
                        s.detail = format!("can't fit {} channels into {}", cap.channels, d.channels);
                        let _ = cap.stop();
                        s.next_try = now + Duration::from_secs(3600);
                        continue;
                    }
                    s.rs = Some(Resampler::new(cap.rate, d.rate, d.channels as usize));
                    s.chain = (!s.spec.effects.trim().is_empty()).then(|| fx::Chain::new(s.spec.effects.trim(), cap.rate, cap.channels as usize));
                    let what = procs::friendly(s.spec.from.name());
                    let what = if s.spec.from.kind() == "app" { what } else { short(s.spec.from.name()) };
                    log("routing", format!("{what} joined, playing to {}", short(&s.spec.to)));
                    s.state = "live";
                    s.detail = if cap.rate != d.rate {
                        format!("Converting {} kHz to {} kHz", cap.rate / 1000, d.rate / 1000)
                    } else {
                        String::new()
                    };
                    s.cap = Some(cap);
                }
                Err(e) => {
                    if s.state != "waiting" || s.detail != e {
                        if s.state == "live" || s.detail == "Starting" {
                            log("routing", format!("waiting: {e}"));
                        }
                    }
                    s.state = "waiting";
                    s.detail = e;
                }
            }
        }
        // Pull every source into its own queue, shaped for its destination.
        for s in slots.iter_mut() {
            let (Some(di), Some(cap)) = (s.dest, s.cap.as_ref()) else { continue };
            tmp.clear();
            if let Err(e) = cap.drain(&mut tmp) {
                let _ = cap.stop();
                s.cap = None;
                s.state = "waiting";
                s.detail = format!("{} stopped, trying again", procs::friendly(s.spec.from.name()));
                s.next_try = now + Duration::from_secs(1);
                log("routing", format!("source stopped ({e}), will retry"));
                continue;
            }
            if tmp.is_empty() {
                continue;
            }
            pick_input(&mut tmp, cap.channels as usize, &s.spec.input);
            if let Some(c) = s.chain.as_mut() {
                c.process(bank, &mut tmp);
                if bank.muted.load(Ordering::Relaxed) {
                    tmp.fill(0.0);
                }
            }
            let d = &dests[di].render;
            // Glide to a level or balance moved while playing, so a fader
            // never clicks.
            let want = gains.get(s.idx).map(|a| f32::from_bits(a.load(Ordering::Relaxed))).unwrap_or(s.spec.gain);
            let step = (want - s.gain) / tmp.len() as f32;
            let mut peak = 0f32;
            for x in tmp.iter_mut() {
                s.gain += step;
                *x *= s.gain;
                peak = peak.max(x.abs());
            }
            s.gain = want;
            let want_pan = s.spec.pan.clamp(-1.0, 1.0);
            let pan_step = (want_pan - s.pan) / tmp.len() as f32;
            if d.channels == 2 && want_pan.abs() > 0.005 {
                // Equal-power balance: the side you turn away from falls with
                // the cosine, so the middle stays as loud as the edges.
                for (i, x) in tmp.iter_mut().enumerate() {
                    s.pan += pan_step;
                    let (l, r) = ((PI * 0.25 * (1.0 - s.pan)).cos(), PI * 0.25 * (1.0 + s.pan));
                    *x *= if i % 2 == 0 { l } else { r };
                }
                s.pan = want_pan;
            } else {
                s.pan = want_pan;
            }
            s.meter = s.meter.max(peak);
            let shaped = wasapi::adapt(&tmp, cap.channels, d.channels).unwrap_or_default();
            let shaped = match s.rs.as_mut() {
                Some(rs) => rs.run(&shaped),
                None => shaped,
            };
            s.queue.extend(shaped);
            // Never let one source drift more than 120 ms (or 6 buffers) behind.
            let cap_ms = (crate::wasapi::latency_ms() as usize * 6).max(120);
            let cap_len = (d.rate as usize * cap_ms / 1000) * d.channels as usize;
            while s.queue.len() > cap_len {
                s.queue.pop_front();
            }
        }
        // Mix per destination: write only what the sources actually have.
        for di in 0..dests.len() {
            let d = &mut dests[di];
            let ch = d.render.channels as usize;
            let have = slots
                .iter()
                .filter(|s| s.dest == Some(di) && s.cap.is_some())
                .map(|s| s.queue.len() / ch)
                .max()
                .unwrap_or(0);
            let space = match d.render.space() {
                Ok(n) => n as usize,
                Err(e) => break_err(&mut slots, di, &format!("{} stopped: {e}", short(&d.name))),
            };
            let n = have.min(space);
            if n == 0 {
                continue;
            }
            mix.clear();
            mix.resize(n * ch, 0.0);
            for s in slots.iter_mut().filter(|s| s.dest == Some(di)) {
                let take = s.queue.len().min(n * ch);
                for (m, x) in mix.iter_mut().zip(s.queue.drain(..take)) {
                    *m += x;
                }
            }
            // The mix's return chain, on the blend, before it plays.
            if let Some(c) = d.chain.as_mut() {
                c.process(bank, &mut mix);
                if bank.muted.load(Ordering::Relaxed) {
                    mix.fill(0.0);
                }
            }
            let _ = d.render.write(&mix);
        }
        if now.duration_since(last_pub) >= Duration::from_millis(40) {
            last_pub = now;
            if let Ok(mut l) = live.lock() {
                l.resize(cfg.routes.len(), RouteLive::default());
                for s in slots.iter_mut() {
                    let mut detail = s.detail.clone();
                    if let Some(c) = s.chain.as_ref().filter(|c| !c.found()) {
                        detail = format!("No effects chain called \"{}\", playing without effects", c.name);
                    }
                    l[s.idx] = RouteLive {
                        state: s.state,
                        detail,
                        peak: s.meter.min(2.0),
                        fx: s.chain.as_mut().map(|c| c.take_live()),
                    };
                    s.meter *= 0.7;
                }
                // The return-track chains: one entry per destination that
                // runs one, published beside the route chains.
                if let Ok(mut mf) = mix_fx.lock() {
                    mf.clear();
                    for d in dests.iter_mut() {
                        if let Some(c) = d.chain.as_mut() {
                            mf.push(c.take_live());
                        }
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    unsafe {
        windows::Win32::Media::timeEndPeriod(1);
    }
    for d in &dests {
        let _ = d.render.stop();
    }
    for s in &slots {
        if let Some(c) = &s.cap {
            let _ = c.stop();
        }
    }
    if let Ok(mut l) = live.lock() {
        for r in l.iter_mut() {
            r.peak = 0.0;
        }
    }
    result
}

fn break_err(slots: &mut [Slot], di: usize, why: &str) -> usize {
    for s in slots.iter_mut().filter(|s| s.dest == Some(di)) {
        s.state = "error";
        s.detail = why.to_string();
    }
    0
}

/// Command-line run: `seconds` (0 = until killed), printing a summary.
pub fn run(cfg: &RouterCfg, bank: &Bank, seconds: u64, report: bool) -> Result<(), String> {
    wasapi::init_com();
    let cfg = &cfg.expanded();
    let gains = gain_cells(cfg);
    cfg.check()?;
    let eps = wasapi::endpoints().map_err(|e| e.to_string())?;
    cfg.validate(&eps)?;
    let stop = AtomicBool::new(false);
    let live = Mutex::new(Vec::new());
    let started = Instant::now();
    std::thread::scope(|sc| {
        if seconds > 0 {
            let stop = &stop;
            sc.spawn(move || {
                std::thread::sleep(Duration::from_secs(seconds));
                stop.store(true, Ordering::Relaxed);
            });
        }
        let log = |_: &'static str, m: String| {
            if report {
                println!("{m}");
            }
        };
        let mix_fx = Mutex::new(Vec::new());
        let r = run_until(cfg, &gains, &stop, &live, &mix_fx, bank, &log);
        if report {
            println!("engine ran {} s", started.elapsed().as_secs().max(1));
        }
        r
    })
}

#[cfg(test)]
mod tests {
    use super::{pick_input, Resampler, RouterCfg, SourceSpec};

    #[test]
    fn parses_both_source_shapes() {
        let j = r#"{"routes":[
            {"from":{"device":"CABLE Input"},"to":"Speakers","gain":0.5},
            {"from":{"process":"discord.exe"},"to":"Speakers","enabled":false,"label":"Chat"}
        ]}"#;
        let cfg: RouterCfg = serde_json::from_str(j).unwrap();
        assert_eq!(cfg.routes.len(), 2);
        assert!(matches!(cfg.routes[0].from, SourceSpec::Device { .. }));
        assert!(matches!(cfg.routes[1].from, SourceSpec::Process { .. }));
        assert_eq!(cfg.routes[1].gain, 1.0);
        assert!(cfg.routes[0].enabled);
        assert!(!cfg.routes[1].enabled);
        assert_eq!(cfg.routes[1].label, "Chat");
        cfg.check().unwrap();
    }

    #[test]
    fn round_trips_through_json() {
        let j = r#"{"routes":[{"from":{"process":"spotify.exe"},"to":"Main","gain":0.8}]}"#;
        let cfg: RouterCfg = serde_json::from_str(j).unwrap();
        let back = serde_json::to_string(&cfg).unwrap();
        assert!(back.contains("\"process\":\"spotify.exe\""));
        assert!(!back.contains("label"));
        let again: RouterCfg = serde_json::from_str(&back).unwrap();
        assert_eq!(again.routes[0].from, cfg.routes[0].from);
    }

    #[test]
    fn rejects_bad_gains_and_empties() {
        let j = r#"{"routes":[{"from":{"device":"x"},"to":"y","gain":9.0}]}"#;
        let cfg: RouterCfg = serde_json::from_str(j).unwrap();
        assert!(cfg.check().is_err());
        let j = r#"{"routes":[]}"#;
        let cfg: RouterCfg = serde_json::from_str(j).unwrap();
        assert!(cfg.check().is_err());
        assert!(cfg.check_each().is_ok());
    }

    #[test]
    fn picks_one_input() {
        let mut b = vec![0.5, 0.0, 0.25, 0.0];
        pick_input(&mut b, 2, "left");
        assert_eq!(b, vec![0.5, 0.5, 0.25, 0.25]);
        let mut b = vec![0.5, 0.1];
        pick_input(&mut b, 2, "");
        assert_eq!(b, vec![0.5, 0.1]);
    }

    #[test]
    fn adapts_channel_counts() {
        use crate::wasapi::adapt;
        assert_eq!(adapt(&[0.5], 1, 2).unwrap(), vec![0.5, 0.5]);
        assert_eq!(adapt(&[0.2, 0.6], 2, 1).unwrap(), vec![0.4]);
        assert_eq!(adapt(&[0.1, 0.2], 2, 2).unwrap(), vec![0.1, 0.2]);
        assert!(adapt(&[0.0; 6], 3, 2).is_err());
    }

    #[test]
    fn resamples_to_the_right_length() {
        let mut rs = Resampler::new(44_100, 48_000, 1);
        let mut total = 0;
        for _ in 0..100 {
            total += rs.run(&[0.25; 441]).len();
        }
        assert!((total as i64 - 48_000).abs() <= 2, "got {total}");
        let mut same = Resampler::new(48_000, 48_000, 2);
        assert_eq!(same.run(&[0.1, 0.2]), vec![0.1, 0.2]);
    }

    #[test]
    fn run_into_matches_run_and_appends() {
        let chunk: Vec<f32> = (0..882).map(|i| (i as f32 * 0.01).sin()).collect();
        for (from, ch) in [(44_100, 2), (48_000, 2), (96_000, 1)] {
            let mut a = Resampler::new(from, 48_000, ch);
            let mut b = Resampler::new(from, 48_000, ch);
            let mut kept = vec![9.0];
            for _ in 0..3 {
                let want = a.run(&chunk);
                let at = kept.len();
                b.run_into(&chunk, &mut kept);
                assert_eq!(&kept[at..], &want[..]);
            }
            assert_eq!(kept[0], 9.0, "earlier contents stay put");
        }
    }

    fn mixer() -> RouterCfg {
        serde_json::from_str(
            r#"{"routes":[{"from":{"device":"Mic"},"to":"Speakers"}],
                "channels":[
                  {"id":"game","name":"Game","from":{"process":"game.exe"},"level":0.5,
                   "sends":{"head":{"level":0.8},"stream":{"level":1,"on":false}}},
                  {"id":"mic","name":"Mic","from":{"device":"Mic"},"muted":true,"sends":{"stream":{}}}],
                "mixes":[
                  {"id":"head","name":"Headphones","to":"Phones"},
                  {"id":"stream","name":"Stream","to":"Cable","level":0.5}]}"#,
        )
        .unwrap()
    }

    #[test]
    fn channels_become_routes() {
        let cfg = mixer();
        let x = cfg.expanded();
        assert!(x.channels.is_empty());
        // The mixes stay on the expanded table so their return chains can be
        // found by output name.
        assert_eq!(x.mixes.len(), 2);
        let names: Vec<_> = x.routes.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(names, ["", "Game to Headphones", "Game to Stream", "Mic to Stream"]);
        let gains: Vec<f32> = x.routes.iter().map(|r| r.gain).collect();
        // 0.5 x 0.8 x 1; a send switched off and a muted channel play at nothing.
        assert_eq!(gains[1..], [0.4, 0.0, 0.0]);
        assert_eq!(x.routes[1].to, "Phones");
        assert!(x.routes.iter().all(|r| r.enabled));
        cfg.check_mixer().unwrap();
    }

    #[test]
    fn mute_keeps_the_route_shape() {
        let a = mixer().expanded();
        let mut m = mixer();
        m.channels[1].muted = false;
        let b = m.expanded();
        assert_eq!(a.routes.len(), b.routes.len());
        assert_eq!(b.routes[3].gain, 0.5);
    }

    #[test]
    fn mixer_checks() {
        let mut m = mixer();
        m.mixes[1].id = "head".into();
        assert!(m.check_mixer().is_err());
        let mut m = mixer();
        m.channels[0].level = 3.0;
        assert!(m.check_mixer().is_err());
        let mut m = mixer();
        m.mixes[0].to = " ".into();
        assert!(m.check_mixer().is_err());
        // A file without channels saves without the keys.
        let plain: RouterCfg = serde_json::from_str(r#"{"routes":[]}"#).unwrap();
        assert_eq!(serde_json::to_value(&plain).unwrap(), serde_json::json!({"routes":[]}));
    }
}
