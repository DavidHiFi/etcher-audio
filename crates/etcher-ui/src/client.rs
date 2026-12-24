//! Talks to the engine from its own threads so drawing never waits on it.

use crate::model::MeterFrame;
use serde_json::{Map, Value};
use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
}

/// Which local service a call goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum To {
    Engine,
    /// The device host: Etcher's own Windows devices and the programs list.
    Devices,
}

/// Anything that answers `/app/*` calls: the real engine over loopback, or the built-in stand-in.
pub trait Backend: Send + 'static {
    fn call(&self, to: To, method: Method, path: &str, body: Option<&Value>) -> Result<Value, String>;
    /// Runs until `on` turns false or the line drops, handing over each meter push.
    fn meters(&self, on: &AtomicBool, push: &mut dyn FnMut(MeterFrame));
    fn bytes(&self, _path: &str) -> Result<Vec<u8>, String> {
        Err("No audio here".into())
    }
}

/// Asks the device host's program to start itself, or to set itself up for good.
fn helper(what: &str) -> Result<Value, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("etcher-devhost.exe");
    if !exe.exists() {
        return Err("This copy of Etcher is missing the part that makes Windows devices. Install Etcher again to get it back.".into());
    }
    let done = std::process::Command::new(exe).arg(what).creation_flags(CREATE_NO_WINDOW).output().map_err(|e| e.to_string())?;
    if done.status.success() {
        return Ok(Value::Null);
    }
    let said = String::from_utf8_lossy(&done.stderr).trim().to_string();
    Err(if said.is_empty() { "Etcher's Windows devices could not be started".into() } else { said })
}

/// Posted to have the sound engine started; the engine itself never sees it.
pub const START_ENGINE: &str = "/start";

/// Starts the sound engine's program, which keeps the sound going after this window closes, and
/// waits for it to answer. Anything already listening there is left alone: a second engine would
/// fight the first for the sound card.
fn start_engine(address: &str) -> Result<Value, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let to: std::net::SocketAddr = address.parse().map_err(|_| format!("{address} is not an address on this computer"))?;
    if !to.ip().is_loopback() {
        return Err("The sound engine is on another computer. Start it there.".into());
    }
    let there = || std::net::TcpStream::connect_timeout(&to, Duration::from_millis(500)).is_ok();
    if there() {
        return Ok(Value::Null);
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("etcher-cli.exe");
    if !exe.exists() {
        return Err("This copy of Etcher is missing its sound engine. Install Etcher again to get it back.".into());
    }
    let none = std::process::Stdio::null;
    let mut child = std::process::Command::new(exe)
        .args(["serve", "--ui-port", &to.port().to_string()])
        .stdin(none())
        .stdout(none())
        .stderr(none())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("The sound engine could not be started: {e}"))?;
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(250));
        if there() {
            return Ok(Value::Null);
        }
        if child.try_wait().is_ok_and(|s| s.is_some()) {
            return Err("The sound engine started, then stopped straight away.".into());
        }
    }
    Err("The sound engine is taking a long time to start".into())
}

/// The address without its `http://`, which `url` puts back.
fn bare(address: &str) -> String {
    address.trim_start_matches("http://").trim_end_matches('/').into()
}

pub struct Http {
    engine: String,
    devices: String,
    agent: ureq::Agent,
    read_only: bool,
}

impl Http {
    pub fn new(engine: &str, devices: &str, read_only: bool) -> Http {
        Http {
            engine: bare(engine),
            devices: bare(devices),
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_millis(800))
                .timeout_read(Duration::from_secs(20))
                .build(),
            read_only,
        }
    }

    fn url(&self, to: To, path: &str) -> String {
        format!("http://{}{path}", if to == To::Engine { &self.engine } else { &self.devices })
    }
}

fn plain_error(e: ureq::Error, to: To) -> String {
    match e {
        ureq::Error::Status(code, r) => {
            let text = r.into_string().unwrap_or_default();
            serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["error"].as_str().or(v["message"].as_str()).map(String::from))
                .unwrap_or_else(|| if text.trim().is_empty() { format!("The engine refused that ({code})") } else { text.trim().chars().take(300).collect() })
        }
        ureq::Error::Transport(_) if to == To::Engine => OFFLINE.into(),
        ureq::Error::Transport(_) => "Etcher's sound devices are not running yet".into(),
    }
}

pub const OFFLINE: &str = "The sound engine is not answering";

impl Backend for Http {
    fn call(&self, to: To, method: Method, path: &str, body: Option<&Value>) -> Result<Value, String> {
        if self.read_only && method != Method::Get {
            return Err("This window is only watching the engine, so nothing was changed".into());
        }
        if to == To::Devices && matches!(path, "/start" | "/install") {
            return helper(&path[1..]);
        }
        if to == To::Engine && path == START_ENGINE {
            return start_engine(&self.engine);
        }
        let url = self.url(to, path);
        let req = match method {
            Method::Get => self.agent.get(&url),
            Method::Post => self.agent.post(&url),
            Method::Put => self.agent.put(&url),
        }
        .set("X-Etcher", "1");
        let r = match body {
            Some(b) => req.set("Content-Type", "application/json").send_string(&b.to_string()),
            None if method == Method::Get => req.call(),
            None => req.set("Content-Type", "application/json").send_string("{}"),
        }
        .map_err(|e| plain_error(e, to))?;
        let mut text = String::new();
        r.into_reader().take(64 << 20).read_to_string(&mut text).map_err(|e| e.to_string())?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| format!("The engine's answer could not be read: {e}"))
    }

    fn meters(&self, on: &AtomicBool, push: &mut dyn FnMut(MeterFrame)) {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_millis(800))
            .timeout_read(Duration::from_secs(3))
            .build();
        let Ok(r) = agent.get(&self.url(To::Engine, "/app/meters")).set("X-Etcher", "1").call() else { return };
        let mut lines = BufReader::new(r.into_reader());
        let mut line = String::new();
        while on.load(Ordering::Relaxed) {
            line.clear();
            match lines.read_line(&mut line) {
                Ok(n) if n > 0 => {}
                _ => return,
            }
            if let Some(m) = line.strip_prefix("data:").and_then(MeterFrame::parse) {
                push(m);
            }
        }
    }

    fn bytes(&self, path: &str) -> Result<Vec<u8>, String> {
        let r = self.agent.get(&self.url(To::Engine, path)).set("X-Etcher", "1").call().map_err(|e| plain_error(e, To::Engine))?;
        let mut v = Vec::new();
        r.into_reader().take(256 << 20).read_to_end(&mut v).map_err(|e| e.to_string())?;
        Ok(v)
    }
}

pub struct Reply {
    pub to: To,
    pub method: Method,
    pub path: String,
    pub result: Result<Value, String>,
}

struct Job {
    /// Waiting jobs with the same key fold into one.
    key: Option<String>,
    to: To,
    method: Method,
    path: String,
    body: Option<Value>,
    /// Nobody is waiting for this one: an answer that says nothing new is thrown away.
    quiet: bool,
}

/// A page asked for again and again.
struct Watch {
    to: To,
    path: &'static str,
    every: Duration,
    due: Instant,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    watch: Vec<Watch>,
    closed: bool,
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
    meters_on: AtomicBool,
    meter_lock: Mutex<()>,
    meter_ready: Condvar,
    meter: Mutex<Option<MeterFrame>>,
    pushes: AtomicU64,
    closed: AtomicBool,
}

pub struct Client {
    shared: Arc<Shared>,
    rx: mpsc::Receiver<Reply>,
    inline: Option<(Arc<dyn Backend + Sync>, mpsc::Sender<Reply>)>,
    /// Changes sent and not yet answered.
    pub writes: usize,
    pub reads: usize,
    kept: Vec<(To, &'static str, f64)>,
}

/// Lays `new` over `old`, going into nested objects.
pub fn merge(old: &mut Value, new: Value) {
    match (old, new) {
        (Value::Object(o), Value::Object(n)) => {
            for (k, v) in n {
                match o.get_mut(&k) {
                    Some(slot) if slot.is_object() && v.is_object() => merge(slot, v),
                    _ => {
                        o.insert(k, v);
                    }
                }
            }
        }
        (o, n) => *o = n,
    }
}

impl Queue {
    fn next(&mut self, to: To) -> Option<Job> {
        let i = self.jobs.iter().position(|j| j.to == to)?;
        self.jobs.remove(i)
    }

    /// The watched page whose turn it is, or how long until one's is.
    fn due(&mut self, to: To, now: Instant) -> Result<Job, Option<Duration>> {
        let Some(w) = self.watch.iter_mut().filter(|w| w.to == to).min_by_key(|w| w.due) else { return Err(None) };
        if w.due > now {
            return Err(Some(w.due - now));
        }
        w.due = now + w.every;
        Ok(Job { key: None, to, method: Method::Get, path: w.path.into(), body: None, quiet: true })
    }

    fn put(&mut self, job: Job) -> bool {
        if job.key.is_some() {
            if let Some(w) = self.jobs.iter_mut().find(|w| w.key == job.key && w.path == job.path && w.method == job.method) {
                match (&mut w.body, job.body) {
                    (Some(a), Some(b)) => merge(a, b),
                    (a, b) => *a = b,
                }
                return false;
            }
        }
        self.jobs.push_back(job);
        true
    }
}

impl Client {
    fn parts() -> (Arc<Shared>, mpsc::Sender<Reply>, mpsc::Receiver<Reply>) {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            queue: Mutex::default(),
            ready: Condvar::new(),
            meters_on: AtomicBool::new(false),
            meter_lock: Mutex::new(()),
            meter_ready: Condvar::new(),
            meter: Mutex::new(None),
            pushes: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        });
        (shared, tx, rx)
    }

    /// Calls run on a worker thread for each service, so a slow one never holds up the other.
    /// Meters have their own, which sleeps while they are off.
    pub fn threaded(backend: Arc<dyn Backend + Sync>, wake: Wake) -> Client {
        let (shared, tx, rx) = Client::parts();
        for (to, name) in [(To::Engine, "etcher-calls"), (To::Devices, "etcher-devices")] {
            let (s, b, w, tx) = (shared.clone(), backend.clone(), wake.clone(), tx.clone());
            // What each page said last, so an unchanged answer does not redraw the window.
            let mut said: HashMap<String, u64> = HashMap::new();
            std::thread::Builder::new()
                .name(name.into())
                .spawn(move || loop {
                    let job = {
                        let mut q = s.queue.lock().unwrap();
                        loop {
                            if q.closed {
                                return;
                            }
                            if let Some(j) = q.next(to) {
                                break j;
                            }
                            q = match q.due(to, Instant::now()) {
                                Ok(j) => break j,
                                Err(Some(wait)) => s.ready.wait_timeout(q, wait).unwrap().0,
                                Err(None) => s.ready.wait(q).unwrap(),
                            };
                        }
                    };
                    let result = b.call(job.to, job.method, &job.path, job.body.as_ref());
                    let news = match &result {
                        // A device host that is still not there is no news either. A lost engine is,
                        // every time: the window decides from it when to start one.
                        r if job.method == Method::Get && (r.is_ok() || (job.quiet && to == To::Devices)) => {
                            let mut h = DefaultHasher::new();
                            r.as_ref().map(Value::to_string).hash(&mut h);
                            let h = h.finish();
                            said.insert(job.path.clone(), h) != Some(h)
                        }
                        // An edit can put a page back to what it said before.
                        _ => {
                            said.clear();
                            true
                        }
                    };
                    if job.quiet && !news {
                        continue;
                    }
                    if tx.send(Reply { to: job.to, method: job.method, path: job.path, result }).is_err() {
                        return;
                    }
                    if news {
                        w();
                    }
                })
                .expect("a worker thread");
        }
        let s = shared.clone();
        std::thread::Builder::new()
            .name("etcher-meters".into())
            .spawn(move || loop {
                {
                    let mut g = s.meter_lock.lock().unwrap();
                    while !s.meters_on.load(Ordering::Relaxed) && !s.closed.load(Ordering::Relaxed) {
                        g = s.meter_ready.wait(g).unwrap();
                    }
                }
                if s.closed.load(Ordering::Relaxed) {
                    return;
                }
                let mut last = None;
                backend.meters(&s.meters_on, &mut |m| {
                    s.pushes.fetch_add(1, Ordering::Relaxed);
                    // Levels that did not move are no reason to draw.
                    if last.as_ref() != Some(&m) {
                        last = Some(m.clone());
                        *s.meter.lock().unwrap() = Some(m);
                        wake();
                    }
                });
                if s.meters_on.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(700));
                }
            })
            .expect("a meter thread");
        Client { shared, rx, inline: None, writes: 0, reads: 0, kept: vec![] }
    }

    /// Every call is answered before it returns. For tests and pictures.
    pub fn inline(backend: Arc<dyn Backend + Sync>) -> Client {
        let (shared, tx, rx) = Client::parts();
        Client { shared, rx, inline: Some((backend, tx)), writes: 0, reads: 0, kept: vec![] }
    }

    fn put(&mut self, job: Job) {
        let write = job.method != Method::Get;
        if let Some((b, tx)) = &self.inline {
            let result = b.call(job.to, job.method, &job.path, job.body.as_ref());
            let _ = tx.send(Reply { to: job.to, method: job.method, path: job.path, result });
        } else {
            if !self.shared.queue.lock().unwrap().put(job) {
                return;
            }
            self.shared.ready.notify_all();
        }
        if write { self.writes += 1 } else { self.reads += 1 }
    }

    /// Keeps these pages fresh, each every so many seconds, without waking the window unless one
    /// says something new. A page new to the list is asked for at once. False when there are no
    /// threads to do it, and the caller has to ask by itself.
    pub fn keep(&mut self, pages: Vec<(To, &'static str, f64)>) -> bool {
        if self.inline.is_some() {
            return false;
        }
        if self.kept != pages {
            let mut q = self.shared.queue.lock().unwrap();
            let (now, old) = (Instant::now(), std::mem::take(&mut q.watch));
            q.watch = pages
                .iter()
                .map(|&(to, path, s)| {
                    let every = Duration::from_secs_f64(s);
                    let due = old.iter().find(|w| w.to == to && w.path == path).map_or(now, |w| w.due.min(now + every));
                    Watch { to, path, every, due }
                })
                .collect();
            self.kept = pages;
            self.shared.ready.notify_all();
        }
        true
    }

    /// Asks for a page once; a second ask while the first waits is dropped.
    pub fn get(&mut self, to: To, path: &str) {
        self.put(Job { key: Some("get".into()), to, method: Method::Get, path: path.into(), body: None, quiet: false });
    }

    pub fn post(&mut self, to: To, path: &str, body: Value) {
        self.put(Job { key: None, to, method: Method::Post, path: path.into(), body: Some(body), quiet: false });
    }

    pub fn put_doc(&mut self, path: &str, body: Value) {
        self.put(Job { key: None, to: To::Engine, method: Method::Put, path: path.into(), body: Some(body), quiet: false });
    }

    /// For drags: posts still waiting under `key` fold into this one.
    pub fn post_latest(&mut self, path: &str, key: &str, body: Value) {
        self.put(Job { key: Some(key.into()), to: To::Engine, method: Method::Post, path: path.into(), body: Some(body), quiet: false });
    }

    pub fn poll(&mut self) -> Option<Reply> {
        let r = self.rx.try_recv().ok()?;
        let n = if r.method == Method::Get { &mut self.reads } else { &mut self.writes };
        *n = n.saturating_sub(1);
        Some(r)
    }

    pub fn set_meters(&self, on: bool) {
        if self.shared.meters_on.swap(on, Ordering::Relaxed) != on {
            let _g = self.shared.meter_lock.lock().unwrap();
            self.shared.meter_ready.notify_all();
        }
    }

    pub fn take_meters(&self) -> Option<MeterFrame> {
        self.shared.meter.lock().unwrap().take()
    }

    pub fn meter_pushes(&self) -> u64 {
        self.shared.pushes.load(Ordering::Relaxed)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        self.shared.meters_on.store(false, Ordering::Relaxed);
        self.shared.queue.lock().unwrap().closed = true;
        self.shared.ready.notify_all();
        let _g = self.shared.meter_lock.lock();
        self.shared.meter_ready.notify_all();
    }
}

pub fn obj(pairs: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Map<_, _>>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn watching_mode_refuses_every_write_before_opening_a_line() {
        // Port 9 answers nothing; a refusal proves the call never got that far.
        let h = Http::new("127.0.0.1:9", "127.0.0.1:9", true);
        for m in [Method::Post, Method::Put] {
            let e = h.call(To::Engine, m, "/app/session/set", Some(&json!({}))).unwrap_err();
            assert!(e.contains("only watching"), "{e}");
        }
        assert_eq!(h.call(To::Engine, Method::Get, "/app/session", None).unwrap_err(), OFFLINE);
    }

    #[test]
    fn an_engine_that_is_already_there_is_never_started_twice() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap().to_string();
        assert_eq!(start_engine(&at), Ok(Value::Null));
        drop(l);
        assert!(start_engine(&at).unwrap_err().contains("missing its sound engine"));
        assert!(start_engine("192.0.2.1:80").unwrap_err().contains("another computer"));
    }

    #[test]
    fn an_address_works_with_and_without_its_http() {
        for a in ["http://127.0.0.1:8768", "127.0.0.1:8768", "http://127.0.0.1:8768/"] {
            assert_eq!(Http::new(a, a, true).url(To::Engine, "/app/session"), "http://127.0.0.1:8768/app/session");
        }
    }

    #[test]
    fn a_slow_device_host_does_not_hold_up_the_engine() {
        struct Slow(Mutex<mpsc::Receiver<()>>);
        impl Backend for Slow {
            fn call(&self, to: To, _: Method, _: &str, _: Option<&Value>) -> Result<Value, String> {
                if to == To::Devices {
                    let _ = self.0.lock().unwrap().recv();
                }
                Ok(Value::Null)
            }
            fn meters(&self, _: &AtomicBool, _: &mut dyn FnMut(MeterFrame)) {}
        }
        let (go, wait) = mpsc::channel();
        let (woke, wake) = mpsc::channel();
        let woke = Mutex::new(woke);
        let mut c = Client::threaded(Arc::new(Slow(Mutex::new(wait))), Arc::new(move || drop(woke.lock().unwrap().send(()))));
        c.post(To::Devices, "/install", json!({}));
        c.get(To::Engine, "/app/session");
        wake.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(c.poll().unwrap().to, To::Engine);
        go.send(()).unwrap();
        wake.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(c.poll().unwrap().to, To::Devices);
    }

    /// Counts its answers and gives each page the next line of a script.
    struct Script(Mutex<VecDeque<Result<Value, String>>>, Mutex<Vec<MeterFrame>>);
    impl Backend for Script {
        fn call(&self, _: To, _: Method, _: &str, _: Option<&Value>) -> Result<Value, String> {
            self.0.lock().unwrap().pop_front().unwrap()
        }
        fn meters(&self, on: &AtomicBool, push: &mut dyn FnMut(MeterFrame)) {
            for m in self.1.lock().unwrap().drain(..) {
                push(m);
            }
            on.store(false, Ordering::Relaxed);
        }
    }

    #[test]
    fn an_answer_that_says_nothing_new_does_not_redraw() {
        let down = || Err(OFFLINE.to_string());
        let script = [Ok(json!(1)), Ok(json!(1)), Ok(json!(2)), Ok(json!(2)), down(), Ok(json!(2)), Ok(json!(2))];
        let n = script.len();
        let woke = Arc::new(AtomicU64::new(0));
        let w = woke.clone();
        let b = Script(Mutex::new(script.into()), Mutex::default());
        let mut c = Client::threaded(Arc::new(b), Arc::new(move || drop(w.fetch_add(1, Ordering::SeqCst))));
        let mut seen = vec![];
        for _ in 0..n {
            c.get(To::Engine, "/app/session");
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while c.poll().is_none() {
                assert!(std::time::Instant::now() < end, "no answer");
                std::thread::sleep(Duration::from_millis(2));
            }
            // The wake comes just after the answer.
            std::thread::sleep(Duration::from_millis(60));
            seen.push(woke.load(Ordering::SeqCst));
        }
        assert_eq!(seen, [1, 1, 2, 2, 3, 4, 4]);
    }

    #[test]
    fn a_kept_page_wakes_the_window_only_with_news() {
        /// Says 0 until told otherwise. The device host is never there.
        struct Page(Arc<AtomicU64>, Arc<AtomicU64>);
        impl Backend for Page {
            fn call(&self, to: To, _: Method, _: &str, _: Option<&Value>) -> Result<Value, String> {
                if to == To::Devices {
                    return Err(OFFLINE.into());
                }
                self.1.fetch_add(1, Ordering::SeqCst);
                Ok(json!(self.0.load(Ordering::SeqCst)))
            }
            fn meters(&self, _: &AtomicBool, _: &mut dyn FnMut(MeterFrame)) {}
        }
        let (says, asked) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (woke, wake) = mpsc::channel();
        let woke = Mutex::new(woke);
        let mut c = Client::threaded(Arc::new(Page(says.clone(), asked.clone())), Arc::new(move || drop(woke.lock().unwrap().send(()))));
        assert!(c.keep(vec![(To::Engine, "/app/session", 0.01), (To::Devices, "/state", 0.01)]));
        let long = Duration::from_secs(10);
        wake.recv_timeout(long).unwrap();
        wake.recv_timeout(long).unwrap();
        assert!(c.poll().is_some() && c.poll().is_some());
        let had = asked.load(Ordering::SeqCst);
        assert!(wake.recv_timeout(Duration::from_millis(400)).is_err(), "woken by an answer it already had");
        assert!(asked.load(Ordering::SeqCst) > had + 3 && c.poll().is_none());
        says.store(7, Ordering::SeqCst);
        wake.recv_timeout(long).unwrap();
        assert_eq!(c.poll().unwrap().result, Ok(json!(7)));
        // Nothing kept, nothing asked.
        c.keep(vec![]);
        std::thread::sleep(Duration::from_millis(100));
        let had = asked.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(asked.load(Ordering::SeqCst), had);
    }

    #[test]
    fn levels_that_did_not_move_do_not_redraw() {
        let still = || MeterFrame::default();
        let moved = MeterFrame { strips: vec![Default::default()], ..Default::default() };
        let b = Script(Mutex::default(), Mutex::new(vec![still(), still(), moved.clone(), moved, still()]));
        let (woke, wake) = mpsc::channel();
        let woke = Mutex::new(woke);
        let c = Client::threaded(Arc::new(b), Arc::new(move || drop(woke.lock().unwrap().send(()))));
        c.set_meters(true);
        for _ in 0..3 {
            wake.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        assert!(wake.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn waiting_drags_fold_together() {
        let mut q = Queue::default();
        let j = |b: Value| Job { key: Some("tlm".into()), to: To::Engine, method: Method::Post, path: "/app/session/set".into(), body: Some(b), quiet: false };
        assert!(q.put(j(json!({"strip":"tlm","volume":0.5,"sends":{"a":{"level":0.1}}}))));
        assert!(!q.put(j(json!({"strip":"tlm","volume":0.7,"sends":{"b":{"level":0.2}}}))));
        assert_eq!(q.jobs.len(), 1);
        assert_eq!(q.jobs[0].body, Some(json!({"strip":"tlm","volume":0.7,"sends":{"a":{"level":0.1},"b":{"level":0.2}}})));
    }
}
