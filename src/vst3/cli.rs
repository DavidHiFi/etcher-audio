//! `etcher-cli vst ...`: scan, list, import an Ableton set, and a self test
//! that loads real plugins, plays sound through them and saves their state.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use super::als::{self, Device};
use super::plugin::{Instance, Runner};
use super::{editor, on_ui, on_ui_timeout, post_ui, scan};
use crate::fx::{self, Bank};
use crate::miditrack::{Ev, Timed};

const RATE: f64 = 48_000.0;

pub fn run(args: &[String]) -> i32 {
    let sub = args.first().map(String::as_str).unwrap_or("");
    let rest = args.get(1..).unwrap_or(&[]);
    match sub {
        "scan" => cmd_scan(rest.iter().any(|a| a == "--full")),
        "scan-one" => cmd_scan_one(rest),
        "probe-one" => cmd_probe_one(rest),
        "list" => cmd_list(),
        "import-als" => cmd_import(rest),
        "probe2" => cmd_probe2(rest),
        "selftest" => cmd_selftest(rest),
        "tape-check" => match check_tape() {
            Ok(()) => 0,
            Err(e) => { eprintln!("Tape Stop: {e}"); 1 }
        },
        "midi-check" => cmd_midi_check(rest),
        _ => {
            println!("vst scan [--full] | vst list | vst tape-check | vst import-als FILE [--rack NAME] [--save CHAIN] | vst selftest [FILE.als] [--vst2] | vst midi-check FILE [NAME] | vst probe-one FILE");
            1
        }
    }
}

/// Two seconds of a plugin's output with one note held, nothing else going in:
/// the note comes on 0.1 s in and goes off at 1.1 s. `play` gets each 10 ms
/// block and the events that land in it (offsets from the block start), the
/// same way a MIDI track hands them over.
fn render_note(ch: usize, mut play: impl FnMut(&mut [f32], &[Timed])) -> Vec<f32> {
    let frames = (RATE * MIDI_SECS) as usize;
    let notes = [(NOTE_ON, Ev::NoteOn { ch: 0, pitch: 60, vel: 100 }), (NOTE_OFF, Ev::NoteOff { ch: 0, pitch: 60, vel: 64 })];
    let mut out = Vec::with_capacity(frames * ch);
    let mut here: Vec<Timed> = Vec::new();
    let mut t = 0usize;
    while t < frames {
        let n = 480.min(frames - t);
        here.clear();
        here.extend(notes.iter().filter(|(at, _)| *at >= t && *at < t + n).map(|(at, ev)| Timed { offset: (*at - t) as u32, ev: *ev }));
        let mut buf = vec![0.0f32; n * ch];
        play(&mut buf, &here);
        out.extend_from_slice(&buf);
        t += n;
    }
    out
}

const MIDI_SECS: f64 = 2.0;
const NOTE_ON: usize = 4_800;
const NOTE_OFF: usize = 52_800;

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

/// `vst midi-check FILE [NAME]`: load one instrument from FILE (a .vst3, or an
/// old-style .dll), play middle C into it through the same path a MIDI track
/// uses, offline with no sound card, and print how loud it got.
fn cmd_midi_check(args: &[String]) -> i32 {
    let Some(file) = args.first().filter(|a| !a.starts_with("--")) else {
        println!("vst midi-check FILE [NAME]   FILE is an instrument: a .vst3 or an old-style .dll");
        return 1;
    };
    let want = args.get(1).cloned().unwrap_or_default().to_ascii_lowercase();
    let path = PathBuf::from(file);
    if !path.exists() {
        println!("FAIL  {} is not there", path.display());
        return 2;
    }
    let ch = 2usize;
    let (name, kind, out) = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")) {
        use crate::vst2::host::{Instance as Inst2, Runner as Run2};
        let p = path.clone();
        let inst = match on_ui_timeout(60, move || Inst2::load(&p, RATE)) {
            Some(Ok(i)) => Arc::new(i),
            Some(Err(e)) => {
                println!("FAIL  {e}");
                return 2;
            }
            None => {
                println!("FAIL  still loading after 60 s");
                return 2;
            }
        };
        if !(inst.facts.synth || inst.facts.inputs < 1) {
            println!("note  {} does not say it is an instrument", inst.name);
        }
        let mut r = Run2::new(Arc::clone(&inst));
        let out = render_note(ch, |b, ev| r.process_events(b, ch, ev));
        release_vst2(r);
        (inst.name.clone(), "VST2", out)
    } else {
        let classes = match scan::scan_one_here(&path) {
            Ok(c) => c,
            Err(e) => {
                println!("FAIL  {e}");
                return 2;
            }
        };
        let named = |c: &super::module::ClassInfo| want.is_empty() || c.name.to_ascii_lowercase().contains(&want) || c.uid.eq_ignore_ascii_case(&want);
        let pick = classes.iter().find(|c| scan::is_instrument(c) && named(c)).or_else(|| classes.iter().find(|c| !want.is_empty() && scan::is_plugin(c) && named(c)));
        let Some(c) = pick else {
            let all: Vec<String> = classes.iter().map(|c| format!("{} [{}]", c.name, c.sub)).collect();
            println!("FAIL  no instrument in {} (it holds: {})", path.display(), all.join(", "));
            return 2;
        };
        let (p, uid) = (path.clone(), c.uid.clone());
        let inst = match on_ui_timeout(60, move || -> Result<Instance, String> {
            let i = Instance::load(&p, &uid, RATE)?;
            i.start_processing()?;
            Ok(i)
        }) {
            Some(Ok(i)) => Arc::new(i),
            Some(Err(e)) => {
                println!("FAIL  {e}");
                return 2;
            }
            None => {
                println!("FAIL  still loading after 60 s");
                return 2;
            }
        };
        if inst.events_in() == 0 {
            println!("FAIL  {} has no note input", inst.name);
            return 1;
        }
        let mut r = Runner::new(Arc::clone(&inst));
        let out = render_note(ch, |b, ev| r.process_events(b, ch, ev));
        let failed = r.failed;
        release(r);
        if failed {
            println!("FAIL  {} stopped while playing", inst.name);
            return 1;
        }
        (inst.name.clone(), "VST3", out)
    };
    let _ = on_ui_timeout(10, || ());
    let part = |from: usize, to: usize| peak(&out[from * ch..(to * ch).min(out.len())]);
    let total = out.len() / ch;
    let (before, held, after) = (part(0, NOTE_ON), part(NOTE_ON, NOTE_OFF), part(NOTE_OFF, total));
    let loudest = peak(&out);
    let finite = out.iter().all(|v| v.is_finite());
    println!("MIDI check: {name} ({kind}), middle C at velocity 100, held 1 s");
    println!("  before the note   peak {before:.4} ({:.1} dB)", db(before));
    println!("  while held        peak {held:.4} ({:.1} dB)", db(held));
    println!("  after note off    peak {after:.4} ({:.1} dB)", db(after));
    println!("  loudest           peak {loudest:.4} ({:.1} dB)", db(loudest));
    if !finite {
        println!("FAIL  the output had bad numbers in it");
        return 1;
    }
    if held < 1e-3 {
        println!("FAIL  silent while the note was held: the note did not reach {name} (or it needs a preset)");
        return 1;
    }
    println!("PASS  {name} played the note: peak {loudest:.4} ({:.1} dB)", db(loudest));
    0
}

fn cmd_scan(full: bool) -> i32 {
    let t = Instant::now();
    let mut code = 0;
    match scan::scan(full, &|l| println!("  {l}")) {
        Ok(c) => {
            println!("{} plugin effects in {} files, {} failed, {:.1} s", c.plugins().len(), c.files.len(), c.failed().len(), t.elapsed().as_secs_f32());
            println!("Saved to {}", scan::cache_path().display());
        }
        Err(e) => {
            println!("{e}");
            code = 2;
        }
    }
    let t = Instant::now();
    match crate::vst2::scan::scan(full, &|l| println!("  {l}")) {
        Ok(c) => {
            println!("{} old-style (VST2) effects in {} files, {} failed, {:.1} s", c.plugins().len(), c.files.len(), c.failed().len(), t.elapsed().as_secs_f32());
            println!("Saved to {}", crate::vst2::scan::cache_path().display());
        }
        Err(e) => {
            println!("VST2: {e}");
            code = 2;
        }
    }
    code
}

/// Run by the VST2 scanner in a child process: open one .dll, print what it
/// is as one JSON line. A crash here only ends this child.
fn cmd_probe2(args: &[String]) -> i32 {
    let Some(p) = args.first() else {
        println!("{}", json!({"error": "no path given"}));
        return 1;
    };
    println!("{}", crate::vst2::scan::probe_here(Path::new(p)));
    0
}

/// Run by the scanner in a child process: open one file, print its classes as
/// one JSON line. A crash here only ends this child.
fn cmd_scan_one(args: &[String]) -> i32 {
    let Some(p) = args.first() else {
        println!("{}", json!({"error": "no path given"}));
        return 1;
    };
    match scan::scan_one_here(Path::new(p)) {
        Ok(classes) => println!("{}", json!({ "classes": classes })),
        Err(e) => println!("{}", json!({ "error": e })),
    }
    0
}

/// Run by a full scan in a child process: actually start one plugin, run
/// silent sound through it, read its settings and open/close its window
/// hidden, printing one JSON line. A crash here only ends this child.
fn cmd_probe_one(args: &[String]) -> i32 {
    let Some(p) = args.first() else {
        println!("{}", json!({"error": "no path given"}));
        return 1;
    };
    match scan::probe_one_here(Path::new(p)) {
        Ok(v) => println!("{v}"),
        Err(e) => println!("{}", json!({ "error": e })),
    }
    0
}

fn cmd_list() -> i32 {
    let c = scan::load_cache();
    let c2 = crate::vst2::scan::load_cache();
    if c.scanned == 0 && c2.scanned == 0 {
        println!("No scan yet. Run: etcher-cli vst scan");
        return 1;
    }
    for p in c.plugins() {
        println!("{:<34} {:<22} {:<16} {}", p.name, p.vendor, p.category, p.uid);
    }
    for (p, e) in c.failed() {
        println!("FAILED {p}: {e}");
    }
    for p in c2.plugins() {
        println!("{:<34} {:<22} {:<16} {}  {}", p.name, p.vendor, "VST2", p.uid, p.path);
    }
    for (p, e) in c2.failed() {
        println!("FAILED (VST2) {p}: {e}");
    }
    0
}

fn ensure_cache() -> scan::Cache {
    let c = scan::load_cache();
    if c.scanned != 0 {
        return c;
    }
    println!("Looking for installed plugins first...");
    scan::scan(false, &|_| {}).unwrap_or(c)
}

fn print_devices(devs: &[Device], depth: usize, cache: &scan::Cache) {
    let pad = "  ".repeat(depth + 1);
    for d in devs {
        match d {
            Device::Rack { name, on, branches } => {
                println!("{pad}[rack] {name}{}", if *on { "" } else { " (off)" });
                for (i, b) in branches.iter().enumerate() {
                    if branches.len() > 1 || !b.name.is_empty() {
                        println!("{pad}  branch {}: {}", i + 1, if b.name.is_empty() { "-" } else { &b.name });
                    }
                    print_devices(&b.devices, depth + 2, cache);
                }
            }
            Device::Plugin(p) => {
                let where_ = if p.format != "vst3" {
                    let c2 = crate::vst2::scan::load_cache();
                    let hit = crate::vst2::parse_uid(&p.uid).and_then(|u| c2.find_uid(u)).or_else(|| c2.find_path(&p.path));
                    match hit {
                        Some(i) => format!("old VST2, installed: {}", i.path),
                        None if Path::new(&p.path).exists() => format!("old VST2, file found: {}", p.path),
                        None => "old VST2, NOT installed".to_string(),
                    }
                } else {
                    match cache.find(&p.uid) {
                        Some(i) => format!("installed: {}", i.path),
                        None => "NOT installed".to_string(),
                    }
                };
                println!(
                    "{pad}{} {}{}  state {} B, ctrl {} B  {}",
                    p.name,
                    p.uid,
                    if p.on { "" } else { " (off)" },
                    p.state_bytes,
                    p.ctrl_bytes,
                    where_
                );
            }
            Device::Native { kind, name, on, params } => {
                let ps: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v:.2}")).collect();
                println!("{pad}[ableton {name} -> etcher {kind}]{} {}", if *on { "" } else { " (off)" }, ps.join(" "));
            }
            Device::Skipped { name, .. } => println!("{pad}[ableton {name}] has no Etcher version"),
        }
    }
}

fn arg_after(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

fn cmd_import(args: &[String]) -> i32 {
    let Some(file) = args.first().filter(|a| !a.starts_with("--")) else {
        println!("vst import-als FILE [--rack NAME] [--save CHAIN]");
        return 1;
    };
    let tracks = match als::read(Path::new(file)) {
        Ok(t) => t,
        Err(e) => {
            println!("{e}");
            return 2;
        }
    };
    let cache = ensure_cache();
    let rack = arg_after(args, "--rack");
    match &rack {
        Some(r) => match als::find_rack(&tracks, r) {
            Some(d) => print_devices(std::slice::from_ref(d), 0, &cache),
            None => match tracks.iter().find(|t| t.name.eq_ignore_ascii_case(r)) {
                Some(t) => print_devices(&t.devices, 0, &cache),
                None => {
                    println!("No rack or track called \"{r}\"");
                    return 2;
                }
            },
        },
        None => {
            for t in &tracks {
                if t.devices.is_empty() {
                    continue;
                }
                println!("Track {}", t.name);
                print_devices(&t.devices, 0, &cache);
            }
        }
    }
    if let Some(chain) = arg_after(args, "--save") {
        let Some(r) = rack else {
            println!("--save needs --rack NAME (a rack or a track)");
            return 1;
        };
        let mut notes = Vec::new();
        let Some(cfg) = als::chain_from(&tracks, &r, &chain, &mut notes) else {
            println!("No rack or track called \"{r}\"");
            return 2;
        };
        for n in &notes {
            println!("note: {n}");
        }
        let path = crate::settings::effects_path();
        let bank = match Bank::load(path.clone()) {
            Ok(b) => b,
            Err(e) => {
                println!("{e}");
                return 2;
            }
        };
        let r = bank.update(|f| {
            f.chains.retain(|c| !c.name.eq_ignore_ascii_case(&chain));
            f.chains.push(cfg);
            Ok(())
        });
        match r {
            Ok(()) => println!("Saved chain \"{chain}\" into {}", path.display()),
            Err(e) => {
                println!("{e}");
                return 2;
            }
        }
    }
    0
}

// ------------------------------------------------------------------ self test

struct Report {
    fails: usize,
}

impl Report {
    fn pass(&mut self, s: impl AsRef<str>) {
        println!("PASS  {}", s.as_ref());
    }
    fn fail(&mut self, s: impl AsRef<str>) {
        self.fails += 1;
        println!("FAIL  {}", s.as_ref());
    }
    fn info(&mut self, s: impl AsRef<str>) {
        println!("      {}", s.as_ref());
    }
}

fn find_by_name(cache: &scan::Cache, name: &str) -> Option<scan::PluginInfo> {
    let all = cache.plugins();
    let n = name.to_ascii_lowercase();
    all.iter().find(|p| p.name.to_ascii_lowercase() == n).or_else(|| all.iter().find(|p| p.name.to_ascii_lowercase().contains(&n))).cloned()
}

fn load(info: &scan::PluginInfo, secs: u64) -> Result<Arc<Instance>, String> {
    let (path, uid) = (PathBuf::from(&info.path), info.uid.clone());
    match on_ui_timeout(secs, move || -> Result<Instance, String> {
        let i = Instance::load(&path, &uid, RATE)?;
        // Processing starts only now that no saved settings are left to
        // apply racing it.
        i.start_processing()?;
        Ok(i)
    }) {
        Some(r) => r.map(Arc::new),
        None => Err(format!("still loading after {secs} s (gave up)")),
    }
}

/// Plugins are released on the thread that made them.
fn release(r: Runner) {
    post_ui(move || drop(r));
}

fn rms_db(x: &[f32]) -> f32 {
    let s: f64 = x.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / x.len().max(1) as f64;
    (10.0 * s.max(1e-20).log10()) as f32
}

/// Play `secs` of a 440 Hz sine through the plugin in 10 ms blocks. Returns
/// the output (interleaved) and whether every sample was a real number.
fn play(r: &mut Runner, ch: usize, secs: f64) -> (Vec<f32>, bool) {
    let frames = (RATE * secs) as usize;
    let mut out = Vec::with_capacity(frames * ch);
    let block = 480;
    let mut t = 0usize;
    while t < frames {
        let n = block.min(frames - t);
        let mut buf = vec![0.0f32; n * ch];
        for f in 0..n {
            let v = 0.25 * (2.0 * std::f64::consts::PI * 440.0 * (t + f) as f64 / RATE).sin() as f32;
            for c in 0..ch {
                buf[f * ch + c] = v;
            }
        }
        r.process(&mut buf, ch);
        out.extend_from_slice(&buf);
        t += n;
    }
    let finite = out.iter().all(|v| v.is_finite());
    (out, finite)
}

/// Exercise a separate instance with generated audio. No driver, editor,
/// session writes or live microphone input are involved.
fn check_tape() -> Result<(), String> {
    let info = find_by_name(&scan::load_cache(), "kHs Tape Stop").ok_or("scan for kHs Tape Stop first")?;
    let inst = load(&info, 20)?;
    let mut runner = Runner::new(Arc::clone(&inst));
    let result = (|| {
        for (n, playing) in [true, false, true, false, true].into_iter().enumerate() {
            let i = Arc::clone(&inst);
            let (_, value) = on_ui(move || {
                if n == 3 { i.set_processing(false)?; i.set_processing(true)?; }
                i.set_param("Play", |v| if n == 0 || v < 0.5 { 1.0 } else { 0.0 })
            })?;
            let (buf, finite) = play(&mut runner, 2, 4.0);
            let level = rms_db(&buf[buf.len() * 3 / 4..]);
            println!("Play {value:.0}, output {level:.1} dB");
            if !finite || runner.failed || (value >= 0.5) != playing || if playing { level < -50.0 } else { level > -65.0 } {
                return Err("unexpected audio after Play or Stop".to_string());
            }
        }
        Ok(())
    })();
    on_ui(move || { drop(runner); drop(inst); });
    result
}

fn second_half(x: &[f32]) -> &[f32] {
    &x[x.len() / 2..]
}

fn diff_db(a: &[f32], b: &[f32]) -> f32 {
    let d: Vec<f32> = a.iter().zip(b).map(|(x, y)| x - y).collect();
    rms_db(&d)
}

fn test_plugin(rep: &mut Report, cache: &scan::Cache, name: &str) -> Option<Arc<Instance>> {
    let Some(info) = find_by_name(cache, name) else {
        rep.fail(format!("{name}: not found in the plugin scan"));
        return None;
    };
    let t = Instant::now();
    let inst = match load(&info, 60) {
        Ok(i) => i,
        Err(e) => {
            rep.fail(format!("{name}: {e}"));
            return None;
        }
    };
    let ms = t.elapsed().as_millis();
    let i2 = Arc::clone(&inst);
    let (lat, params, editor) = on_ui(move || (i2.refresh_latency(), i2.param_count(), i2.has_editor()));
    rep.pass(format!("{} loaded in {ms} ms: buses in {:?} out {:?}, {params} settings, delay {lat} samples, own window {editor}", inst.name, inst.ins(), inst.outs()));
    for ch in [2usize, 1] {
        let mut r = Runner::new(Arc::clone(&inst));
        let (out, finite) = play(&mut r, ch, 2.0);
        let failed = r.failed;
        release(r);
        let level = rms_db(second_half(&out));
        let what = if ch == 2 { "stereo" } else { "mono" };
        if failed || !finite {
            rep.fail(format!("{}: {what} sine gave bad output (failed {failed}, finite {finite})", inst.name));
        } else {
            rep.pass(format!("{}: {what} sine in at -15 dB, out at {level:.1} dB{}", inst.name, if level < -90.0 { " (silent: this plugin removed the tone)" } else { "" }));
        }
    }
    Some(inst)
}

fn state_round_trip(rep: &mut Report, cache: &scan::Cache, a: &Arc<Instance>) {
    let name = a.name.clone();
    let a2 = Arc::clone(a);
    let (st, ct) = match on_ui(move || a2.state()) {
        Ok(s) => s,
        Err(e) => {
            rep.fail(format!("{name}: cannot read its state: {e}"));
            return;
        }
    };
    let Some(info) = cache.find(&a.uid) else { return };
    let b = match load(&info, 60) {
        Ok(b) => b,
        Err(e) => {
            rep.fail(format!("{name}: second copy: {e}"));
            return;
        }
    };
    let (b2, st2, ct2) = (Arc::clone(&b), st.clone(), ct.clone());
    let r = on_ui(move || {
        b2.set_state(&st2, &ct2)?;
        b2.state()
    });
    match r {
        Ok((st3, ct3)) => {
            let same = st3 == st && ct3 == ct;
            rep.pass(format!(
                "{name}: state round trip, {} + {} bytes out, {} + {} back, {}",
                st.len(),
                ct.len(),
                st3.len(),
                ct3.len(),
                if same { "identical" } else { "differs in bytes (plugin rewrites it)" }
            ));
        }
        Err(e) => rep.fail(format!("{name}: state did not load back: {e}")),
    }
    drop(b);
}

fn default_als() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default();
    home.join("Documents").join("Main Setup Project").join("Main Setup.als")
}

const RACK: &str = "Live Spoken Word Microphone Signal Proccessing";

fn test_als(rep: &mut Report, cache: &scan::Cache, file: &Path) {
    let tracks = match als::read(file) {
        Ok(t) => t,
        Err(e) => {
            rep.fail(format!("Ableton set: {e}"));
            return;
        }
    };
    let Some(rack) = als::find_rack(&tracks, RACK) else {
        rep.fail(format!("Ableton set: no rack called \"{RACK}\""));
        return;
    };
    let found = als::plugins(std::slice::from_ref(rack));
    let names: Vec<String> = found.iter().map(|p| format!("{} ({}, {} B)", p.name, p.rack.last().cloned().unwrap_or_default(), p.state_bytes)).collect();
    rep.pass(format!("Ableton set read: {} plugins in the mic rack", found.len()));
    for n in names {
        rep.info(n);
    }
    for want in ["Clear", "Pro-Q 4"] {
        let Some(p) = found.iter().find(|p| p.name.contains(want)) else {
            rep.fail(format!("Ableton set: no {want} in the rack"));
            continue;
        };
        let Some(info) = cache.find(&p.uid) else {
            rep.fail(format!("Ableton {}: class id {} is not installed", p.name, p.uid));
            continue;
        };
        let with_state = match load(&info, 60) {
            Ok(i) => i,
            Err(e) => {
                rep.fail(format!("Ableton {}: {e}", p.name));
                continue;
            }
        };
        let (i2, st, ct) = (Arc::clone(&with_state), p.state.clone(), p.ctrl.clone());
        if let Err(e) = on_ui(move || i2.set_state(&st, &ct)) {
            rep.fail(format!("Ableton {}: its saved settings did not load: {e}", p.name));
            continue;
        }
        let fresh = match load(&info, 60) {
            Ok(i) => i,
            Err(_) => continue,
        };
        let mut ra = Runner::new(Arc::clone(&with_state));
        let mut rb = Runner::new(Arc::clone(&fresh));
        let (oa, fa) = play(&mut ra, 2, 2.0);
        let (ob, _) = play(&mut rb, 2, 2.0);
        release(ra);
        release(rb);
        let d = diff_db(second_half(&oa), second_half(&ob));
        if !fa {
            rep.fail(format!("Ableton {}: bad output with the saved settings", p.name));
        } else {
            rep.pass(format!(
                "Ableton {} loaded with its saved settings ({} + {} bytes): out {:.1} dB, differs from a fresh copy by {:.1} dB{}",
                p.name,
                p.state.len(),
                p.ctrl.len(),
                rms_db(second_half(&oa)),
                d,
                if d < -100.0 { " (same as default for this tone)" } else { "" }
            ));
        }
        // Saved settings survive a trip through Etcher's own copy too.
        state_round_trip(rep, cache, &with_state);
    }
    // The rack as an Etcher chain, run through the real chain code.
    let mut notes = Vec::new();
    let Some(cfg) = als::chain_from(&tracks, RACK, "Mic (from Ableton)", &mut notes) else { return };
    for n in &notes {
        rep.info(format!("note: {n}"));
    }
    let bank = Bank::new(fx::seed(), None);
    let cname = cfg.name.clone();
    if let Err(e) = bank.update(|f| {
        f.chains.push(cfg);
        Ok(())
    }) {
        rep.fail(format!("imported chain does not pass the effects check: {e}"));
        return;
    }
    let cfg = bank.chain(&cname).unwrap();
    rep.pass(format!("imported chain passes the effects check: {} top-level step(s), JSON {} bytes", cfg.effects.len(), serde_json::to_string(&cfg).map(|s| s.len()).unwrap_or(0)));
    let mut chain = fx::Chain::new(&cname, RATE as u32, 2);
    let t = Instant::now();
    let mut buf = vec![0.0f32; 960];
    let mut loaded = 0;
    let mut total = 0;
    while t.elapsed() < Duration::from_secs(90) {
        for f in 0..480 {
            let v = 0.25 * (2.0 * std::f64::consts::PI * 440.0 * f as f64 / RATE).sin() as f32;
            buf[f * 2] = v;
            buf[f * 2 + 1] = v;
        }
        chain.process(&bank, &mut buf);
        let ov = super::live::overview();
        let live: Vec<&serde_json::Value> = ov["live"].as_array().map(|a| a.iter().filter(|l| l["chain"] == cname.as_str()).collect()).unwrap_or_default();
        total = live.len();
        loaded = live.iter().filter(|l| l["loaded"] == true).count();
        // A plugin that is still queued looks like this one: not loaded, no
        // error. Wait until every step has settled one way or the other.
        let settled = live.iter().filter(|l| l["loaded"] == true || l["error"].as_str().unwrap_or("") != "").count();
        let busy = live.iter().any(|l| l["loading"] == true);
        if total > 0 && settled == total && !busy && t.elapsed() > Duration::from_secs(1) {
            for l in &live {
                if l["error"].as_str().unwrap_or("") != "" {
                    rep.info(format!("{}: {}", l["name"], l["error"]));
                }
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let finite = buf.iter().all(|v| v.is_finite());
    let msg = format!("imported chain running in the router's chain code: {loaded} of {total} plugins live after {:.1} s, output {:.1} dB", t.elapsed().as_secs_f32(), rms_db(&buf));
    if total > 0 && loaded > 0 && finite {
        rep.pass(msg);
    } else {
        rep.fail(msg);
    }
    drop(chain);
}

fn test_editor(rep: &mut Report, inst: &Arc<Instance>) {
    let closed = Arc::new(AtomicBool::new(false));
    let (i2, c2) = (Arc::clone(inst), Arc::clone(&closed));
    let r = on_ui(move || editor::open(i2, "Etcher self test", false, Box::new(move |_| c2.store(true, Ordering::Relaxed))));
    match r {
        Ok(hwnd) => {
            let (w, h) = on_ui(move || editor::client_size(hwnd));
            on_ui(move || editor::close(hwnd));
            let left = on_ui(editor::open_count);
            if closed.load(Ordering::Relaxed) && left == 0 && w > 0 && h > 0 {
                rep.pass(format!("{}: own window opened hidden at {w} x {h}, closed cleanly, plugin kept running", inst.name));
            } else {
                rep.fail(format!("{}: window {w} x {h}, close ran {}, still open {left}", inst.name, closed.load(Ordering::Relaxed)));
            }
        }
        Err(e) => rep.fail(format!("{}: window did not open: {e}", inst.name)),
    }
}

fn test_moduleinfo(rep: &mut Report, cache: &scan::Cache) {
    let Some(f) = cache.files.iter().find(|f| f.source == "moduleinfo" && !f.classes.is_empty()) else {
        rep.info("no plugin with a moduleinfo.json to cross-check");
        return;
    };
    let p = Path::new(&f.path);
    let from_info: Vec<String> = scan::moduleinfo(p).unwrap_or_default().into_iter().map(|c| c.uid).collect();
    match scan::scan_one_child(p, scan::SCAN_TIMEOUT) {
        Ok(classes) => {
            let from_factory: Vec<String> = classes.into_iter().map(|c| c.uid).collect();
            let ok = !from_info.is_empty() && from_info.iter().all(|u| from_factory.contains(u));
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if ok {
                rep.pass(format!("{name}: moduleinfo class ids match what the plugin itself reports ({})", from_info.len()));
            } else {
                rep.fail(format!("{name}: moduleinfo {from_info:?} vs plugin {from_factory:?}"));
            }
        }
        Err(e) => rep.fail(format!("child-process scan of {}: {e}", f.path)),
    }
}

/// A 1 kHz sine, 1 s, stereo at 48 kHz, through an old-style plugin in 10 ms
/// blocks. Returns what went in and what came out (both interleaved).
fn play_vst2(r: &mut crate::vst2::host::Runner, ch: usize, secs: f64) -> (Vec<f32>, Vec<f32>) {
    let frames = (RATE * secs) as usize;
    let (mut inp, mut out) = (Vec::with_capacity(frames * ch), Vec::with_capacity(frames * ch));
    let mut t = 0usize;
    while t < frames {
        let n = 480.min(frames - t);
        let mut buf = vec![0.0f32; n * ch];
        for f in 0..n {
            let v = 0.25 * (2.0 * std::f64::consts::PI * 1000.0 * (t + f) as f64 / RATE).sin() as f32;
            for c in 0..ch {
                buf[f * ch + c] = v;
            }
        }
        inp.extend_from_slice(&buf);
        r.process(&mut buf, ch);
        out.extend_from_slice(&buf);
        t += n;
    }
    (inp, out)
}

/// Old-style (VST2) hosting, on the owner's Pitchproof with the settings saved
/// in their Ableton set.
fn test_vst2(rep: &mut Report, als_path: &Path) {
    use crate::vst2::host::{Instance as Inst2, Runner as Run2};
    // Where Pitchproof is and what Live saved for it.
    let (mut file, mut chunk) = (PathBuf::from("C:/Program Files/VSTPlugins/pitchproof-x64.dll"), Vec::new());
    match als::read(als_path) {
        Ok(tracks) => {
            let mut all = Vec::new();
            for t in &tracks {
                all.extend(als::plugins(&t.devices).into_iter().cloned());
            }
            match all.iter().find(|p| p.format == "vst2" && p.name.to_lowercase().starts_with("pitchproof")) {
                Some(p) => {
                    if !p.path.is_empty() && Path::new(&p.path).exists() {
                        file = PathBuf::from(&p.path);
                    }
                    chunk = p.state.clone();
                    rep.pass(format!("Ableton set: {} (number {}) has {} saved bytes", p.name, p.uid, chunk.len()));
                }
                None => rep.fail("Ableton set: no Pitchproof in it"),
            }
        }
        Err(e) => rep.fail(format!("Ableton set: {e}")),
    }
    if !file.exists() {
        rep.fail(format!("Pitchproof is not at {}", file.display()));
        return;
    }
    let (f2, t) = (file.clone(), Instant::now());
    let inst = match on_ui_timeout(60, move || Inst2::load(&f2, RATE)) {
        Some(Ok(i)) => Arc::new(i),
        Some(Err(e)) => {
            rep.fail(format!("VST2 load: {e}"));
            return;
        }
        None => {
            rep.fail("VST2 load: still loading after 60 s");
            return;
        }
    };
    let f = inst.facts.clone();
    rep.pass(format!(
        "VST2 {} by {} loaded in {} ms: number {}, {} in, {} out, {} settings, saves its own block {}, own window {}",
        inst.name,
        f.vendor,
        t.elapsed().as_millis(),
        f.uid,
        f.inputs,
        f.outputs,
        f.params,
        f.chunks,
        f.editor
    ));
    // Restore the set's block, then read it back.
    let before = {
        let i2 = Arc::clone(&inst);
        on_ui(move || i2.state())
    };
    match &before {
        Ok(b) => rep.info(format!("fresh plugin state: {} bytes", b.len())),
        Err(e) => rep.info(format!("fresh plugin state not readable: {e}")),
    }
    if !chunk.is_empty() {
        let (i2, c2) = (Arc::clone(&inst), chunk.clone());
        match on_ui(move || i2.set_state(&c2)) {
            Ok(()) => rep.pass(format!("saved block of {} bytes restored", chunk.len())),
            Err(e) => rep.fail(format!("saved block did not load: {e}")),
        }
    }
    let i2 = Arc::clone(&inst);
    match on_ui(move || i2.state()) {
        Ok(b) => rep.pass(format!("chunk read back: {} bytes{}", b.len(), if b == chunk { ", identical to the set's" } else { ", differs from the set's bytes (plugin rewrites it)" })),
        Err(e) => rep.fail(format!("chunk read back: {e}")),
    }
    // Sound through it.
    let mut r = Run2::new(Arc::clone(&inst));
    let (inp, out) = play_vst2(&mut r, 2, 1.0);
    release_vst2(r);
    let finite = out.iter().all(|v| v.is_finite());
    let (ri, ro) = (rms_db(second_half(&inp)), rms_db(second_half(&out)));
    let d = diff_db(second_half(&inp), second_half(&out));
    println!("      RMS in {ri:.2} dB, RMS out {ro:.2} dB, difference {d:.2} dB");
    // Rising zero crossings of the left channel over the second half: about how high the tone is.
    let tone = |x: &[f32]| {
        let l: Vec<f32> = second_half(x).chunks(2).map(|c| c[0]).collect();
        let n = l.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        n as f64 / (l.len() as f64 / RATE)
    };
    println!("      tone in about {:.0} Hz, tone out about {:.0} Hz", tone(&inp), tone(&out));
    if !finite {
        rep.fail("VST2 sound: output has bad numbers");
    } else if ro < -90.0 {
        rep.fail("VST2 sound: output is silent");
    } else if d < -60.0 {
        rep.fail("VST2 sound: output is the same as the input");
    } else {
        rep.pass(format!("VST2 sound: 1 kHz in at {ri:.1} dB, out at {ro:.1} dB, not silent, finite, different from the input"));
    }
    let i2 = Arc::clone(&inst);
    post_ui(move || drop(i2));
    drop(inst);
    test_vst2_chain(rep, &file, &chunk);
}

/// The same plugin through the router's own chain code, next to a step whose
/// file is gone: the missing one must report why and let the sound through.
fn test_vst2_chain(rep: &mut Report, file: &Path, chunk: &[u8]) {
    use crate::fx::{ChainCfg, EffectCfg};
    let real = EffectCfg { kind: "vst2".into(), on: true, uid: "1886417519".into(), name: "Pitchproof".into(), path: file.to_string_lossy().to_string(), state: super::b64(chunk), ..Default::default() };
    let gone = EffectCfg { kind: "vst2".into(), on: true, uid: "123456".into(), name: "Gone".into(), path: "C:/no such folder/gone.dll".into(), ..Default::default() };
    let bank = Bank::new(fx::seed(), None);
    let cfg = ChainCfg { name: "VST2 test".into(), about: String::new(), effects: vec![gone, real] };
    if let Err(e) = bank.update(|f| {
        f.chains.push(cfg);
        Ok(())
    }) {
        rep.fail(format!("VST2 chain does not pass the effects check: {e}"));
        return;
    }
    rep.pass("VST2 chain passes the effects check");
    let mut chain = fx::Chain::new("VST2 test", RATE as u32, 2);
    let t = Instant::now();
    let (mut inp, mut out) = (Vec::new(), Vec::new());
    let mut pos = 0usize;
    let mut settled = false;
    while t.elapsed() < Duration::from_secs(30) {
        let mut buf = vec![0.0f32; 960];
        for f in 0..480 {
            let v = 0.25 * (2.0 * std::f64::consts::PI * 1000.0 * (pos + f) as f64 / RATE).sin() as f32;
            buf[f * 2] = v;
            buf[f * 2 + 1] = v;
        }
        pos += 480;
        let before = buf.clone();
        chain.process(&bank, &mut buf);
        let ov = crate::vst2::live::overview();
        let live: Vec<&serde_json::Value> = ov["live"].as_array().map(|a| a.iter().filter(|l| l["chain"] == "VST2 test").collect()).unwrap_or_default();
        let done = live.len() == 2 && live.iter().all(|l| l["loaded"] == true || l["error"].as_str().unwrap_or("") != "") && !live.iter().any(|l| l["loading"] == true);
        if done {
            settled = true;
            // Keep a second of sound after everything has settled.
            inp.extend_from_slice(&before);
            out.extend_from_slice(&buf);
            if out.len() >= 96_000 {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ov = crate::vst2::live::overview();
    let live: Vec<serde_json::Value> = ov["live"].as_array().cloned().unwrap_or_default().into_iter().filter(|l| l["chain"] == "VST2 test").collect();
    let gone_err = live.iter().find(|l| l["name"] == "Gone").map(|l| l["error"].as_str().unwrap_or("").to_string()).unwrap_or_default();
    let real_ok = live.iter().any(|l| l["name"] == "Pitchproof" && l["loaded"] == true);
    let finite = out.iter().all(|v| v.is_finite());
    let changed = !out.is_empty() && diff_db(second_half(&inp), second_half(&out)) > -60.0 && rms_db(second_half(&out)) > -90.0;
    println!("      missing file said: {gone_err}");
    let msg = format!("VST2 chain after {:.1} s: Pitchproof live {real_ok}, missing file reported {}, output {:.1} dB, finite {finite}", t.elapsed().as_secs_f32(), !gone_err.is_empty(), rms_db(second_half(&out)));
    if settled && real_ok && !gone_err.is_empty() && finite && changed {
        rep.pass(msg);
    } else {
        rep.fail(msg);
    }
    drop(chain);
}

fn release_vst2(r: crate::vst2::host::Runner) {
    post_ui(move || drop(r));
}

fn cmd_selftest(args: &[String]) -> i32 {
    let mut rep = Report { fails: 0 };
    let t = Instant::now();
    let only_vst2 = args.iter().any(|a| a == "--vst2");
    let file = args.iter().find(|a| !a.starts_with("--")).map(PathBuf::from).unwrap_or_else(default_als);
    if only_vst2 {
        test_vst2(&mut rep, &file);
        let _ = on_ui_timeout(10, || ());
        println!("{} failed, {:.1} s", rep.fails, t.elapsed().as_secs_f32());
        return if rep.fails == 0 { 0 } else { 1 };
    }
    println!("Plugin list: {}", scan::cache_path().display());
    let cache = match scan::scan(false, &|_| {}) {
        Ok(c) => c,
        Err(e) => {
            println!("FAIL  scan: {e}");
            return 2;
        }
    };
    rep.pass(format!("scan: {} plugin effects in {} files, {} files failed", cache.plugins().len(), cache.files.len(), cache.failed().len()));
    for (p, e) in cache.failed().iter().take(10) {
        rep.info(format!("{p}: {e}"));
    }
    test_moduleinfo(&mut rep, &cache);

    let mut proq = None;
    for name in ["Pro-Q 4", "Pro-G", "Clear"] {
        if let Some(i) = test_plugin(&mut rep, &cache, name) {
            state_round_trip(&mut rep, &cache, &i);
            if name == "Pro-Q 4" {
                proq = Some(i);
            } else {
                post_ui(move || drop(i));
            }
        }
    }
    if let Some(i) = &proq {
        test_editor(&mut rep, i);
    }
    if let Some(i) = proq.take() {
        post_ui(move || drop(i));
    }

    test_als(&mut rep, &cache, &file);
    test_vst2(&mut rep, &file);

    // Last, because a plugin that hangs while loading keeps the plugin thread.
    match find_by_name(&cache, "Avalon") {
        Some(info) => match load(&info, 90) {
            Ok(i) => {
                rep.pass(format!("UADx {} loaded ({} settings)", i.name, i.param_count()));
                let mut r = Runner::new(Arc::clone(&i));
                let (out, finite) = play(&mut r, 2, 1.0);
                release(r);
                rep.info(format!("UADx output {:.1} dB, finite {finite}", rms_db(second_half(&out))));
                post_ui(move || drop(i));
            }
            Err(e) => rep.info(format!("UADx Avalon did not load: {e}")),
        },
        None => rep.info("UADx Avalon is not in the plugin scan"),
    }
    // Let queued releases run before the summary.
    let _ = on_ui_timeout(10, || ());
    println!("{} failed, {:.1} s", rep.fails, t.elapsed().as_secs_f32());
    if rep.fails == 0 {
        0
    } else {
        1
    }
}
