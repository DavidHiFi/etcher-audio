//! The plugin's one event loop. Stream Deck talks in, Etcher is polled while a
//! key that needs it is on screen, and every change is drawn as a new key
//! picture only when the picture really changed.

use crate::actions::{self, Data, Do, Ev, Mode, Nav};
use crate::gfx;
use crate::model::{Fx, Session};
use crate::net::{self, Frame, WsReader, WsWriter};
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const PREFIX: &str = "com.davidhifi.etcher.";

/// What the keys on screen need from Etcher right now.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Needs {
    pub session: bool,
    pub fx: bool,
    pub mixer: bool,
    pub meters: bool,
    /// Clip keys: what is playing changes without the session changing.
    pub live: bool,
}

impl Needs {
    fn any(&self) -> bool {
        self.session || self.fx || self.mixer || self.meters || self.live
    }
}

enum Msg {
    Sd(Value),
    SdPing(Vec<u8>),
    SdClosed,
    Down,
    Session(Session),
    Fx(Fx),
    FxUnavailable,
    Mixer(Value),
    Posted(String, Result<(), String>),
    Lists(String, String, Value),
}

enum Job {
    Post { ctx: String, path: &'static str, body: Value, hold: Option<HoldPost> },
    Lists { ctx: String, action: String },
}

#[derive(Clone)]
enum HoldPost {
    Press(Arc<AtomicBool>),
    Release(Arc<AtomicBool>),
}

fn should_post(hold: Option<&HoldPost>, closing: bool) -> bool {
    match hold {
        Some(HoldPost::Release(attempted)) => attempted.load(Ordering::Acquire),
        Some(HoldPost::Press(attempted)) if !closing => {
            attempted.store(true, Ordering::Release);
            true
        }
        _ => !closing,
    }
}

struct Key {
    action: String,
    settings: Value,
    device: String,
    down_at: Option<Instant>,
    long_fired: bool,
    /// When a held step key repeats next.
    rep_at: Option<Instant>,
    /// The matching release, resolved with the settings and FX present at press time.
    release: Option<Vec<Do>>,
    hold_attempted: Arc<AtomicBool>,
    shown: u64,
}

impl Key {
    fn begin_hold(&mut self, data: &Data, nav: &Nav) -> Vec<Do> {
        if self.release.is_some() {
            return vec![];
        }
        if !data.up {
            return vec![Do::Alert("Etcher is offline".into())];
        }
        if self.action == "setting" {
            let chain = self.settings["chain"].as_str().unwrap_or("");
            let effect = self.settings["effect"].as_str().unwrap_or("");
            if data.fx.as_ref().and_then(|fx| fx.find(chain, effect)).is_none() {
                return vec![Do::Alert("The effect is unavailable".into())];
            }
        }
        let press = actions::react(&self.action, &self.settings, Ev::Down, data, nav);
        self.hold_attempted = Arc::new(AtomicBool::new(false));
        self.release = Some(actions::react(&self.action, &self.settings, Ev::Up, data, nav));
        press
    }

    fn end_hold(&mut self) -> Vec<Do> {
        self.release.take().unwrap_or_default()
    }
}

/// A held step key waits this long, then repeats at the second pace.
const REPEAT_FIRST: Duration = Duration::from_millis(400);
const REPEAT_EVERY: Duration = Duration::from_millis(150);
/// After a write, give the poll this long to bring the new value back.
const SETTLE: Duration = Duration::from_millis(50);

struct Core {
    w: WsWriter,
    uuid: String,
    keys: HashMap<String, Key>,
    data: Data,
    nav: Nav,
    needs: Arc<Mutex<Needs>>,
    poll: Sender<()>,
    jobs: Sender<Job>,
    device: String,
    /// Writes sent and not yet answered, and when the last one came back.
    pending: usize,
    settled_at: Instant,
    sd_closed: bool,
}

/// Poll Etcher while something on screen needs it; never spin.
fn poller(tx: Sender<Msg>, needs: Arc<Mutex<Needs>>, rx: Receiver<()>) {
    let mut up = false;
    let mut back = Duration::from_secs(1);
    let mut prev = Needs::default();
    let (mut last_sess, mut last_fx, mut last_mix): (Option<Session>, u64, u64) = (None, 0, 0);
    let mut last_rev = String::new();
    let mut last_live = String::new();
    let mut tick = 0u32;
    let mut wait = Duration::from_secs(60);
    loop {
        let forced = match rx.recv_timeout(wait) {
            Ok(()) => {
                while rx.try_recv().is_ok() {}
                true
            }
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let n = *needs.lock().unwrap();
        if !n.any() {
            wait = Duration::from_secs(60);
            prev = n;
            continue;
        }
        if n.session && !prev.session {
            last_sess = None;
            last_rev.clear();
        }
        if n.fx && !prev.fx {
            last_fx = 0;
        }
        if n.mixer && !prev.mixer {
            last_mix = 0;
        }
        prev = n;
        tick = tick.wrapping_add(1);
        // Without meters, a tiny read of the change counter and the playing
        // slots says whether the full session moved. An app without that page
        // falls through to the full read every poll.
        let mut still = false;
        if !n.meters && !forced && up && last_sess.is_some() {
            if let Some(sig) = net::get("/app/clips/live").ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
                let key = format!("{}|{}", sig["rev"], sig["play"]);
                still = key == last_live;
                last_live = key;
            }
        }
        let full = if still { None } else { Some(net::get("/app/session")) };
        match full {
            None => {}
            Some(Err(_)) => {
                if up || last_sess.is_some() || tick == 1 {
                    let _ = tx.send(Msg::Down);
                }
                up = false;
                last_sess = None;
                last_fx = 0;
                last_mix = 0;
                last_rev.clear();
                last_live.clear();
                wait = back;
                back = (back * 2).min(Duration::from_secs(10));
                continue;
            }
            Some(Ok(text)) => {
                back = Duration::from_secs(1);
                if !up {
                    up = true;
                    last_sess = None;
                }
                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                    let rev = v["rev"].to_string();
                    // Clips start and stop without bumping rev. The tiny page above
                    // catches that; without it, clip keys read every poll.
                    let same_rev = v.get("rev").is_some() && rev == last_rev && !n.meters && !n.live && last_sess.is_some();
                    if !same_rev {
                        last_rev = rev;
                        if let Some(s) = Session::parse(&v) {
                            let changed = n.meters || last_sess.as_ref().is_none_or(|o| !o.same_but_meters(&s));
                            if changed {
                                last_sess = Some(s.clone());
                                let _ = tx.send(Msg::Session(s));
                            }
                        }
                    }
                }
            }
        }
        if n.fx && (forced || tick % 2 == 0 || last_fx == 0) {
            let fresh = net::get("/app/fx?brief=1").ok().and_then(|text| {
                let h = hash(&text);
                if h != last_fx {
                    if let Ok(v) = serde_json::from_str::<Value>(&text) {
                        last_fx = h;
                        let _ = tx.send(Msg::Fx(Fx::parse(&v)));
                    } else {
                        return None;
                    }
                }
                Some(())
            });
            if fresh.is_none() {
                last_fx = 0;
                let _ = tx.send(Msg::FxUnavailable);
            }
        }
        if n.mixer && (forced || tick % 4 == 0 || last_mix == 0) {
            if let Ok(text) = net::get("/app/mixer") {
                let h = hash(&text);
                if h != last_mix {
                    last_mix = h;
                    if let Ok(v) = serde_json::from_str::<Value>(&text) {
                        let _ = tx.send(Msg::Mixer(v));
                    }
                }
            }
        }
        wait = Duration::from_millis(if n.meters { 100 } else { 250 });
    }
}

fn hash<T: Hash + ?Sized>(t: &T) -> u64 {
    let mut h = DefaultHasher::new();
    t.hash(&mut h);
    h.finish().max(1)
}

/// Posts and the lists the settings panel fills from, one at a time.
fn worker(tx: Sender<Msg>, rx: Receiver<Job>, poll: Sender<()>, closing: Arc<AtomicBool>) {
    while let Ok(job) = rx.recv() {
        match job {
            Job::Post { ctx, path, body, hold } => {
                if !should_post(hold.as_ref(), closing.load(Ordering::Acquire)) {
                    let _ = tx.send(Msg::Posted(ctx, Ok(())));
                    continue;
                }
                let r = net::post(path, &body.to_string()).map_err(|error| match error {
                    // The key may have gone away while the request was in flight.
                    // A rejected press must never change the effect on release.
                    net::PostError::Rejected(message) => {
                        if let Some(HoldPost::Press(attempted)) = &hold {
                            attempted.store(false, Ordering::Release);
                        }
                        message
                    }
                    net::PostError::Uncertain(message) => message,
                });
                let _ = tx.send(Msg::Posted(ctx, r));
                let _ = poll.send(());
            }
            Job::Lists { ctx, action } if !closing.load(Ordering::Acquire) => {
                let _ = tx.send(Msg::Lists(ctx, action, lists()));
            }
            Job::Lists { .. } => {}
        }
    }
}

fn get_json(path: &str) -> Option<Value> {
    serde_json::from_str(&net::get(path).ok()?).ok()
}

/// Everything a settings panel can pick from, read fresh from Etcher.
pub fn lists() -> Value {
    let session = get_json("/app/session").and_then(|v| Session::parse(&v));
    let up = session.is_some();
    let s = session.unwrap_or_default();
    let fx = get_json("/app/fx?brief=1").map(|v| Fx::parse(&v)).unwrap_or_default();
    let chains: Vec<Value> = fx
        .chains
        .iter()
        .map(|c| {
            let effects: Vec<Value> = fx
                .refs(&c.name)
                .iter()
                .map(|(depth, r, title, e)| {
                    let mut params: Vec<Value> = fx.kinds.get(&e.kind).map(|k| k.params.iter().map(|p| json!({"id": p.id, "label": if p.label.is_empty() { &p.id } else { &p.label }, "kind": p.kind})).collect()).unwrap_or_default();
                    let tape_stop = e.tape_stop_play("Play");
                    if e.kind == "plugin" {
                        let mut ids: Vec<_> = e.params.keys().map(String::as_str)
                            .filter(|id| !e.tape_stop_play(id))
                            .collect();
                        ids.sort_unstable();
                        if tape_stop {
                            params.push(json!({"id": "Play", "label": "Play", "kind": "switch"}));
                        }
                        params.extend(ids.into_iter().map(|id| json!({"id": id, "label": id})));
                    }
                    json!({"ref": r, "title": title, "depth": depth, "kind": e.kind, "group": !e.kids.is_empty() || e.kind == "group", "params": params, "tapeStop": tape_stop})
                })
                .collect();
            json!({"name": c.name, "effects": effects})
        })
        .collect();
    let mixer = get_json("/app/mixer");
    let devices: Vec<Value> = mixer
        .as_ref()
        .and_then(|m| m["devices"].as_array())
        .map(|a| a.iter().map(|d| json!({"id": d["id"], "name": d["name"], "flow": d["flow"], "apps": d["apps"].as_array().map(|x| x.iter().map(|p| json!({"key": p["key"], "name": p["name"]})).collect::<Vec<_>>()).unwrap_or_default()})).collect())
        .unwrap_or_default();
    let sources = get_json("/app/devices").and_then(|v| v["devices"].as_array().cloned()).unwrap_or_default();
    let apps = get_json("/app/apps").and_then(|v| v["apps"].as_array().cloned()).unwrap_or_default();
    json!({
        "up": up,
        "tracks": s.tracks.iter().map(|t| json!({"id": t.id, "name": t.name})).collect::<Vec<_>>(),
        "returns": s.returns.iter().map(|r| json!({"id": r.id, "name": r.name})).collect::<Vec<_>>(),
        "chains": chains,
        "mixer": devices,
        "inputs": sources.iter().filter(|d| d["flow"] == "capture").map(|d| json!({"id": d["id"], "name": d["name"]})).collect::<Vec<_>>(),
        "apps": apps.iter().map(|a| json!({"exe": a["exe"], "name": a["name"]})).collect::<Vec<_>>(),
    })
}

impl Core {
    fn send(&mut self, v: Value) {
        if !self.sd_closed && self.w.text(&v.to_string()).is_err() {
            self.sd_closed = true;
        }
    }

    fn remove_key(&mut self, ctx: &str) {
        if let Some(mut key) = self.keys.remove(ctx) {
            let todo = key.end_hold();
            self.dispatch(ctx, todo, Some(HoldPost::Release(key.hold_attempted)));
        }
    }

    fn update_needs(&mut self) {
        let mut n = Needs::default();
        for k in self.keys.values() {
            if !actions::works_offline(&k.action) {
                n.session = true;
            }
            let (f, m, me) = actions::needs(&k.action);
            n.fx |= f;
            n.mixer |= m;
            n.meters |= me;
            n.live |= actions::needs_live(&k.action);
        }
        let mut cur = self.needs.lock().unwrap();
        if *cur != n {
            *cur = n;
            drop(cur);
            let _ = self.poll.send(());
        }
    }

    fn draw(&mut self, ctx: &str) {
        let Some(k) = self.keys.get(ctx) else { return };
        if k.settings.get("face").and_then(|v| v.as_str()) == Some("own") {
            // The owner's own picture: never touch the image or title, only the state.
            let Some(n) = actions::own_state(&k.action, &k.settings, &self.data, &self.nav) else { return };
            let h = 1 + n as u64;
            if k.shown == h {
                return;
            }
            if let Some(k) = self.keys.get_mut(ctx) {
                k.shown = h;
            }
            self.send(json!({"event": "setState", "context": ctx, "payload": {"state": n}}));
            return;
        }
        let face = actions::render(&k.action, &k.settings, &self.data, &self.nav);
        let svg = gfx::key_svg(&face);
        let h = hash(&svg);
        if k.shown == h {
            return;
        }
        let url = gfx::data_url(&svg);
        if let Some(k) = self.keys.get_mut(ctx) {
            k.shown = h;
        }
        self.send(json!({"event": "setImage", "context": ctx, "payload": {"image": url, "target": 0, "state": 0}}));
    }

    fn draw_all(&mut self) {
        let ctxs: Vec<String> = self.keys.keys().cloned().collect();
        for c in ctxs {
            self.draw(&c);
        }
    }

    fn do_all(&mut self, ctx: &str, todo: Vec<Do>) {
        self.dispatch(ctx, todo, None);
    }

    fn dispatch(&mut self, ctx: &str, todo: Vec<Do>, hold: Option<HoldPost>) {
        let mut redraw = false;
        for d in todo {
            match d {
                Do::Post(path, body) => {
                    self.pending += 1;
                    let _ = self.jobs.send(Job::Post { ctx: ctx.to_string(), path, body, hold: hold.clone() });
                }
                Do::Profile(p) => {
                    let dev = self.keys.get(ctx).map(|k| k.device.clone()).unwrap_or_else(|| self.device.clone());
                    self.send(json!({"event": "switchToProfile", "context": self.uuid, "device": dev, "payload": {"profile": p}}));
                }
                Do::Back => {
                    let dev = self.keys.get(ctx).map(|k| k.device.clone()).unwrap_or_else(|| self.device.clone());
                    let up = actions::back_to(self.keys.values().filter(|k| k.device == dev).map(|k| k.action.as_str()));
                    let payload = match up { Some(p) => json!({"profile": p}), None => json!({}) };
                    self.send(json!({"event": "switchToProfile", "context": self.uuid, "device": dev, "payload": payload}));
                }
                Do::Alert(_) => self.send(json!({"event": "showAlert", "context": ctx})),
                other => {
                    actions::navigate(&mut self.nav, &self.data, &other);
                    redraw = true;
                }
            }
        }
        if redraw {
            self.draw_all();
        }
    }

    fn press(&mut self, ctx: &str, ev: Ev) {
        let Some(k) = self.keys.get(ctx) else { return };
        let (action, settings) = (k.action.clone(), k.settings.clone());
        if !self.data.up && !actions::works_offline(&action) {
            self.send(json!({"event": "showAlert", "context": ctx}));
            return;
        }
        let todo = actions::react(&action, &settings, ev, &self.data, &self.nav);
        self.do_all(ctx, todo);
    }

    fn on_sd(&mut self, v: Value) {
        let ctx = v["context"].as_str().unwrap_or("").to_string();
        let name = v["event"].as_str().unwrap_or("");
        let action = v["action"].as_str().unwrap_or("").strip_prefix(PREFIX).unwrap_or("").to_string();
        match name {
            "willAppear" => {
                self.remove_key(&ctx);
                let dev = v["device"].as_str().unwrap_or("").to_string();
                if !dev.is_empty() {
                    self.device = dev.clone();
                }
                self.keys.insert(ctx.clone(), Key { action, settings: v["payload"]["settings"].clone(), device: dev, down_at: None, long_fired: false, rep_at: None, release: None, hold_attempted: Arc::default(), shown: 0 });
                self.update_needs();
                self.draw(&ctx);
            }
            "willDisappear" => {
                self.remove_key(&ctx);
                self.update_needs();
            }
            "didReceiveSettings" => {
                if let Some(k) = self.keys.get_mut(&ctx) {
                    k.settings = v["payload"]["settings"].clone();
                }
                self.draw(&ctx);
            }
            "keyDown" | "keyUp" => {
                let down = name == "keyDown";
                let Some(k) = self.keys.get_mut(&ctx) else { return };
                if v["payload"].get("settings").is_some() {
                    k.settings = v["payload"]["settings"].clone();
                }
                if k.release.is_some() {
                    if !down {
                        let todo = k.end_hold();
                        let hold = HoldPost::Release(k.hold_attempted.clone());
                        self.dispatch(&ctx, todo, Some(hold));
                    }
                    return;
                }
                match actions::mode(&k.action, &k.settings) {
                    Mode::Instant => {
                        k.rep_at = None;
                        if down {
                            self.press(&ctx, Ev::Down);
                        }
                    }
                    Mode::Repeat => {
                        k.rep_at = if down { Some(Instant::now() + REPEAT_FIRST) } else { None };
                        if down {
                            self.press(&ctx, Ev::Short);
                        }
                    }
                    Mode::Hold => {
                        if down {
                            let todo = k.begin_hold(&self.data, &self.nav);
                            let hold = HoldPost::Press(k.hold_attempted.clone());
                            self.dispatch(&ctx, todo, Some(hold));
                        }
                    }
                    Mode::Timed => {
                        if down {
                            k.down_at = Some(Instant::now());
                            k.long_fired = false;
                        } else if let Some(t) = k.down_at.take() {
                            let fired = k.long_fired;
                            k.long_fired = false;
                            if !fired && t.elapsed() < Duration::from_millis(actions::LONG_MS) {
                                self.press(&ctx, Ev::Short);
                            } else if !fired {
                                self.press(&ctx, Ev::Long);
                            }
                        }
                    }
                }
            }
            "propertyInspectorDidAppear" => {
                let _ = self.jobs.send(Job::Lists { ctx, action });
            }
            "sendToPlugin" => {
                if v["payload"]["event"] == "lists" {
                    let _ = self.jobs.send(Job::Lists { ctx, action });
                }
            }
            "deviceDidConnect" => {
                if let Some(d) = v["device"].as_str() {
                    self.device = d.to_string();
                }
            }
            "deviceDidDisconnect" => {
                if let Some(device) = v["device"].as_str() {
                    let contexts: Vec<_> = self.keys.iter()
                        .filter(|(_, key)| key.device == device)
                        .map(|(ctx, _)| ctx.clone())
                        .collect();
                    for ctx in contexts {
                        self.remove_key(&ctx);
                    }
                    self.update_needs();
                }
            }
            "systemDidWakeUp" => {
                let _ = self.poll.send(());
            }
            _ => {}
        }
    }

    /// Keys held past the long-press time fire once, while still down.
    fn fire_long(&mut self) {
        let due: Vec<String> = self
            .keys
            .iter()
            .filter(|(_, k)| k.down_at.is_some_and(|t| !k.long_fired && t.elapsed() >= Duration::from_millis(actions::LONG_MS)))
            .map(|(c, _)| c.clone())
            .collect();
        for c in due {
            if let Some(k) = self.keys.get_mut(&c) {
                k.long_fired = true;
            }
            self.press(&c, Ev::Long);
        }
    }

    /// Held step keys fire again, unless the last write has not come back yet.
    fn fire_repeat(&mut self) {
        let now = Instant::now();
        let due: Vec<String> = self.keys.iter().filter(|(_, k)| k.rep_at.is_some_and(|t| t <= now)).map(|(c, _)| c.clone()).collect();
        for c in due {
            let busy = self.pending > 0 || self.settled_at.elapsed() < SETTLE;
            if let Some(k) = self.keys.get_mut(&c) {
                k.rep_at = Some(now + if busy { SETTLE } else { REPEAT_EVERY });
            }
            if !busy {
                self.press(&c, Ev::Short);
            }
        }
    }

    /// How long until the next long press or repeat is due.
    fn next_long(&self) -> Option<Duration> {
        let now = Instant::now();
        let longs = self.keys.values().filter_map(|k| k.down_at.filter(|_| !k.long_fired)).map(|t| Duration::from_millis(actions::LONG_MS).saturating_sub(t.elapsed()));
        let reps = self.keys.values().filter_map(|k| k.rep_at).map(|t| t.saturating_duration_since(now));
        longs.chain(reps).min()
    }

    fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Sd(v) => self.on_sd(v),
            Msg::SdPing(payload) => {
                if self.w.pong(&payload).is_err() {
                    self.sd_closed = true;
                }
            }
            Msg::SdClosed => self.sd_closed = true,
            Msg::Down => {
                self.data.up = false;
                self.data.fx = None;
                self.draw_all();
            }
            Msg::Session(mut s) => {
                // Smooth the level so a meter falls gently instead of flickering.
                if let Some(old) = &self.data.session {
                    for t in &mut s.tracks {
                        if let Some(o) = old.tracks.iter().find(|o| o.id == t.id) {
                            t.peak = t.peak.max(o.peak * 0.75);
                            if t.peak < 0.001 {
                                t.peak = 0.0;
                            }
                        }
                    }
                }
                let first = !self.data.up;
                self.data.up = true;
                self.data.session = Some(s);
                if first && self.nav.track.is_empty() {
                    if let Some(t) = self.data.session.as_ref().and_then(|s| s.tracks.first()) {
                        self.nav.track = t.id.clone();
                    }
                }
                self.draw_all();
            }
            Msg::Fx(f) => {
                self.data.fx = Some(f);
                self.draw_all();
            }
            Msg::FxUnavailable => {
                if self.data.fx.take().is_some() {
                    self.draw_all();
                }
            }
            Msg::Mixer(v) => {
                self.data.mixer = Some(v);
                self.draw_all();
            }
            Msg::Posted(ctx, r) => {
                self.pending = self.pending.saturating_sub(1);
                self.settled_at = Instant::now();
                if r.is_err() {
                    self.send(json!({"event": "showAlert", "context": ctx}));
                }
            }
            Msg::Lists(ctx, action, payload) => {
                self.send(json!({"event": "sendToPropertyInspector", "action": format!("{PREFIX}{action}"), "context": ctx, "payload": {"event": "lists", "lists": payload}}));
            }
        }
    }
}

/// Run until Stream Deck closes the socket.
pub fn run(mut w: WsWriter, mut r: WsReader, uuid: String, register: String) {
    if w.text(&json!({"event": register, "uuid": uuid}).to_string()).is_err() {
        return;
    }
    let (tx, rx) = channel::<Msg>();
    let (poll_tx, poll_rx) = channel::<()>();
    let (job_tx, job_rx) = channel::<Job>();
    let needs = Arc::new(Mutex::new(Needs::default()));
    let closing = Arc::new(AtomicBool::new(false));

    {
        let (tx, closing) = (tx.clone(), closing.clone());
        thread::spawn(move || {
            while let Ok(f) = r.next() {
                match f {
                    Frame::Text(t) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&t) {
                            if tx.send(Msg::Sd(v)).is_err() {
                                return;
                            }
                        }
                    }
                    Frame::Ping(payload) => {
                        if tx.send(Msg::SdPing(payload)).is_err() {
                            return;
                        }
                    }
                    Frame::Close => break,
                }
            }
            closing.store(true, Ordering::Release);
            let _ = tx.send(Msg::SdClosed);
        });
    }
    {
        let (tx, needs) = (tx.clone(), needs.clone());
        thread::spawn(move || poller(tx, needs, poll_rx));
    }
    let worker_thread = {
        let (tx, poll, closing) = (tx.clone(), poll_tx.clone(), closing.clone());
        thread::spawn(move || worker(tx, job_rx, poll, closing))
    };

    let mut core = Core { w, uuid, keys: HashMap::new(), data: Data::default(), nav: Nav::default(), needs, poll: poll_tx, jobs: job_tx, device: String::new(), pending: 0, settled_at: Instant::now(), sd_closed: false };
    while !core.sd_closed {
        let wait = core.next_long().unwrap_or(Duration::from_secs(3600));
        match rx.recv_timeout(wait) {
            Ok(m) => core.on_msg(m),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if !core.sd_closed {
            core.fire_long();
            core.fire_repeat();
        }
    }
    closing.store(true, Ordering::Release);
    let contexts: Vec<_> = core.keys.keys().cloned().collect();
    for ctx in contexts {
        core.remove_key(&ctx);
    }
    drop(core);
    let _ = worker_thread.join();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_only_posts_releases_for_attempted_holds() {
        let attempted = Arc::new(AtomicBool::new(false));
        let press = HoldPost::Press(attempted.clone());
        let release = HoldPost::Release(attempted);
        assert!(!should_post(None, true));
        assert!(!should_post(Some(&press), true));
        assert!(!should_post(Some(&release), true));
        assert!(should_post(Some(&press), false));
        assert!(should_post(Some(&release), true));
    }

    #[test]
    fn tape_stop_hold_releases_original_target_once_after_state_changes() {
        let mut key = Key {
            action: "setting".into(),
            settings: json!({"chain": "voice", "effect": "Tape", "param": "play", "mode": "hold"}),
            device: String::new(),
            down_at: None,
            long_fired: false,
            rep_at: None,
            release: None,
            hold_attempted: Arc::default(),
            shown: 0,
        };
        let mut data = Data::default();
        let nav = Nav::default();

        assert!(matches!(key.begin_hold(&data, &nav).as_slice(), [Do::Alert(_)]));
        assert!(key.end_hold().is_empty());

        data.up = true;
        assert!(matches!(key.begin_hold(&data, &nav).as_slice(), [Do::Alert(_)]));
        assert!(key.end_hold().is_empty());
        data.fx = Some(Fx::parse(&json!({
            "bypass": true,
            "chains": [{"name": "voice", "effects": [
                {"kind": "plugin", "name": "kHs Tape Stop", "label": "Tape", "params": {"Play": 1}}
            ]}]
        })));
        assert_eq!(
            key.begin_hold(&data, &nav),
            vec![Do::Post("/app/fx/effect", json!({"chain": "voice", "effect": "Tape", "params": {"Play": 0}}))]
        );
        assert!(key.begin_hold(&data, &nav).is_empty());

        data.up = false;
        data.fx = None;
        key.settings = json!({"chain": "other", "effect": "Different", "param": "mix", "mode": "toggle"});
        assert!(key.begin_hold(&data, &nav).is_empty());
        assert_eq!(
            key.end_hold(),
            vec![Do::Post("/app/fx/effect", json!({"chain": "voice", "effect": "Tape", "params": {"Play": 1}}))]
        );
        assert!(key.end_hold().is_empty());
    }
}
