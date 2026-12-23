//! Works the whole window against the real sound engine and asks the engine itself what changed:
//! `drive <etcher-cli.exe> <folder>`. Only for a throwaway machine, because it edits the set it finds.
use eframe::egui::{Key, Modifiers};
use etcher_ui::{
    app::App,
    client::{Backend, Client, Http, Method, To},
    gpu::{Gpu, Stage},
    model::{gain, ArrClip, EffectKind, Param, Step},
};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, process::{Child, Command, Stdio}, sync::Arc, time::{Duration, Instant}};

const PORT: &str = "8768";

struct Drive {
    s: Stage,
    http: Arc<Http>,
    passed: usize,
    failed: Vec<String>,
}

fn near(v: &Value, want: f32) -> bool {
    v.as_f64().is_some_and(|x| (x as f32 - want).abs() <= want.abs().max(1.0) * 1e-3)
}

impl Drive {
    fn get(&self, path: &str) -> Value {
        self.http.call(To::Engine, Method::Get, path, None).unwrap_or(Value::Null)
    }
    fn ses(&self) -> Value {
        self.get("/app/session")["session"].take()
    }
    fn frame(&mut self) {
        self.s.skip(1.0 / 30.0);
        std::thread::sleep(Duration::from_millis(10));
    }
    fn bad(&self) -> Option<String> {
        self.s.app.toasts.iter().find(|t| t.bad).map(|t| t.text.clone())
    }

    /// Does something in the window, then waits until the engine itself says it happened.
    fn act(&mut self, what: &str, act: impl FnOnce(&mut Stage), ok: impl Fn(&Drive) -> bool) -> bool {
        self.s.app.toasts.clear();
        act(&mut self.s);
        let t = Instant::now();
        let mut wrong = None;
        let mut good = false;
        while t.elapsed() < Duration::from_secs(8) {
            self.frame();
            wrong = wrong.or_else(|| self.bad());
            if self.s.app.client.writes == 0 && ok(self) {
                good = true;
                break;
            }
        }
        // The window must end up showing what the engine holds.
        let mut same = false;
        let t = Instant::now();
        while good && !same && t.elapsed() < Duration::from_secs(8) {
            self.frame();
            wrong = wrong.or_else(|| self.bad());
            let (theirs, ours) = (self.ses(), &self.s.app.ses);
            same = serde_json::from_value::<etcher_ui::model::Session>(theirs).is_ok_and(|x| x == **ours);
        }
        if good && same && wrong.is_none() {
            self.passed += 1;
            println!("PASS {what}");
            return true;
        }
        let why = format!("{what}: engine {}, window {}, notice {wrong:?}", if good { "agreed" } else { "never changed" }, if same { "matches" } else { "differs or was not compared" });
        println!("FAIL {why}");
        self.failed.push(why);
        false
    }

    fn newest(&self, list: &str) -> String {
        self.ses()[list].as_array().and_then(|l| l.last()).and_then(|t| t["id"].as_str()).unwrap_or_default().into()
    }
}

fn strip<'a>(s: &'a Value, id: &str) -> &'a Value {
    ["tracks", "returns", "groups"].iter().filter_map(|l| s[*l].as_array()).flatten().find(|t| t["id"] == id).unwrap_or(&Value::Null)
}

fn count(s: &Value, list: &str) -> usize {
    s[list].as_array().map_or(0, Vec::len)
}

/// A setting a third of the way up, on one of its steps and never where it started.
fn third(p: &Param) -> f32 {
    let step = if !p.choices.is_empty() { 1.0 } else { p.step };
    let on = |v: f32| if step > 0.0 { p.min + ((v - p.min) / step).round() * step } else { v }.clamp(p.min, p.max);
    let v = on(p.min + (p.max - p.min) / 3.0);
    if (v - p.def).abs() > 1e-6 { v } else { on(p.max) }
}

fn tone(at: &Path) {
    let n = 48_000u32;
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((36 + n * 4).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend([1, 0, 2, 0]);
    b.extend(48_000u32.to_le_bytes());
    b.extend(192_000u32.to_le_bytes());
    b.extend([4, 0, 16, 0]);
    b.extend(b"data");
    b.extend((n * 4).to_le_bytes());
    for i in 0..n {
        let v = ((i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 8_000.0) as i16;
        b.extend(v.to_le_bytes());
        b.extend(v.to_le_bytes());
    }
    std::fs::write(at, b).unwrap();
}

struct Engine(Child);
impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn main() {
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        eprintln!("This changes the set it finds, so it only runs on a throwaway machine.");
        std::process::exit(2);
    }
    let a: Vec<String> = std::env::args().collect();
    let dir = std::env::current_dir().unwrap().join(PathBuf::from(&a[2]));
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine(Command::new(&a[1]).args(["serve", "--ui-port", PORT]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("the engine"));

    let http = Arc::new(Http::new(&format!("127.0.0.1:{PORT}"), "127.0.0.1:8771", false));
    let mut app = App::new(Client::threaded(http.clone(), Arc::new(|| {})), None);
    app.saved.welcomed = true;
    app.saved.start_engine = false;
    app.saved.own_devices = false;
    let mut d = Drive { s: Stage::new(app, 1440.0, 900.0), http, passed: 0, failed: vec![] };
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(40) && !(d.s.app.loaded && !d.s.app.fx.kinds.is_empty()) {
        d.frame();
    }
    assert!(d.s.app.loaded, "the window never read the engine's set");
    let kinds: Vec<EffectKind> = d.s.app.fx.kinds.clone();
    println!("loaded: {} tracks, {} returns, {} effects", d.s.app.ses.tracks.len(), d.s.app.ses.returns.len(), kinds.len());

    // Tracks
    let was = count(&d.ses(), "tracks");
    d.act("add an audio track", |s| s.app.add_strip("track"), |d| count(&d.ses(), "tracks") == was + 1);
    let one = d.newest("tracks");
    d.s.app.rename = None;
    d.act("add a MIDI track", |s| s.app.add_strip("midi"), |d| count(&d.ses(), "tracks") == was + 2);
    let two = d.newest("tracks");
    d.s.app.rename = None;
    let rets = count(&d.ses(), "returns");
    d.act("add a return", |s| s.app.add_strip("return"), |d| count(&d.ses(), "returns") == rets + 1);
    let ret = d.newest("returns");
    d.s.app.rename = None;
    d.s.app.pick(&one, false, false);

    d.act("rename a track", |s| s.app.rename_strip(&one, "Drive test"), |d| strip(&d.ses(), &one)["name"] == "Drive test");
    d.act("volume", |s| s.app.set_volume(&one, -6.0), |d| near(&strip(&d.ses(), &one)["volume"], gain(-6.0)));
    d.act("pan", |s| s.app.set_pan(&one, -0.5), |d| near(&strip(&d.ses(), &one)["pan"], -0.5));
    d.act("Main volume", |s| s.app.set_volume("master", -3.0), |d| near(&d.ses()["master"]["volume"], gain(-3.0)));
    d.act("a dragged fader ends where it was let go", |s| for i in 0..60 { s.app.set_volume(&one, -30.0 + i as f32 * 0.4); s.skip(1.0 / 60.0); }, |d| near(&strip(&d.ses(), &one)["volume"], gain(-30.0 + 59.0 * 0.4)));
    d.act("send", |s| s.app.set_send(&one, &ret, Some(-9.0)), |d| near(&strip(&d.ses(), &one)["sends"][&ret]["level"], gain(-9.0)));
    d.act("send before the fader", |s| s.app.send_flag(&one, &ret, Some(true), None), |d| strip(&d.ses(), &one)["sends"][&ret]["pre"] == true);
    d.act("send off", |s| s.app.send_flag(&one, &ret, None, Some(true)), |d| strip(&d.ses(), &one)["sends"][&ret]["off"] == true);
    d.act("take the send out", |s| s.app.set_send(&one, &ret, None), |d| strip(&d.ses(), &one)["sends"][&ret].is_null());
    for what in ["mute", "solo", "arm", "monitor"] {
        let was = strip(&d.ses(), &one)[what] == true;
        d.act(&format!("{what} pressed"), |s| s.app.flip(&one, what, false), |d| (strip(&d.ses(), &one)[what] == true) != was);
        d.act(&format!("{what} pressed again"), |s| s.app.flip(&one, what, false), |d| (strip(&d.ses(), &one)[what] == true) == was);
    }
    d.act("colour", |s| s.app.set_strip(&one, json!({"color": "mauve"})), |d| strip(&d.ses(), &one)["color"] == "mauve");
    d.act("a return's own Windows device", |s| s.app.set_strip(&ret, json!({"to": format!("device:etcher:{ret}:to")})), |d| strip(&d.ses(), &ret)["to"] == format!("device:etcher:{ret}:to"));
    d.act("a track's own Windows device", |s| s.app.set_strip(&one, json!({"from": {"device": format!("etcher:{one}:from")}, "input": ""})), |d| strip(&d.ses(), &one)["from"]["device"] == format!("etcher:{one}:from"));
    let place = |d: &Drive, id: &str| d.ses()["tracks"].as_array().and_then(|l| l.iter().position(|t| t["id"] == id));
    let at = place(&d, &two).unwrap_or(0);
    d.act("move a track left", |s| s.app.move_strip(&two, -1), |d| place(d, &two) == Some(at - 1));
    let n = count(&d.ses(), "tracks");
    d.act("duplicate", |s| s.app.post("/app/session/duplicate", json!({"strip": one})), |d| count(&d.ses(), "tracks") == n + 1);
    d.act("undo with Ctrl+Z", |s| s.key(Key::Z, Modifiers::CTRL), |d| count(&d.ses(), "tracks") == n);
    let g = count(&d.ses(), "groups");
    d.act("group two tracks", |s| s.app.post("/app/session/group", json!({"strips": [one, two]})), |d| count(&d.ses(), "groups") == g + 1);
    let group = d.newest("groups");
    d.act("ungroup", |s| s.app.post("/app/session/ungroup", json!({"group": group})), |d| count(&d.ses(), "groups") == g);

    // Every built-in effect, every one of its settings
    let mut settings = 0;
    for k in &kinds {
        // The Looper's buttons are pressed, not kept: they let go of each other, as in Ableton.
        let vals: Vec<(String, f32)> = k.params.iter().filter(|p| k.id != "looper" || !matches!(p.id.as_str(), "capture" | "overdub" | "play" | "clear" | "undo")).map(|p| (p.id.clone(), third(p))).collect();
        settings += vals.len();
        let kind = k.id.clone();
        let step = Step { kind: k.id.clone(), on: true, ..Default::default() };
        let chain = |d: &Drive| {
            let name = strip(&d.ses(), &one)["effects"].as_str().unwrap_or_default().to_string();
            (name.clone(), d.get("/app/fx")["chains"].as_array().and_then(|l| l.iter().find(|c| c["name"] == name).cloned()).unwrap_or(Value::Null))
        };
        if !d.act(&format!("add {}", k.name), |s| s.app.add_step(&one, step, None), |d| chain(d).1["effects"][0]["kind"] == kind) {
            continue;
        }
        let name = chain(&d).0;
        let spot = (name.clone(), vec![0usize]);
        d.act(
            &format!("{}: all {} settings", k.name, vals.len()),
            |s| for (p, v) in &vals { s.app.set_param(&spot, p, *v) },
            |d| vals.iter().all(|(p, v)| near(&chain(d).1["effects"][0]["params"][p], *v)),
        );
        if k.id == "looper" {
            let on = |d: &Drive, p: &str| chain(d).1["effects"][0]["params"][p].as_f64().unwrap_or(0.0) >= 0.5;
            d.act("Looper: Record", |s| s.app.set_param(&spot, "capture", 1.0), |d| on(d, "capture"));
            d.act("Looper: Play closes the take", |s| s.app.set_param(&spot, "play", 1.0), |d| on(d, "play") && !on(d, "capture"));
        }
        d.act(&format!("{} off", k.name), |s| s.app.step_on(&spot, false), |d| chain(d).1["effects"][0]["on"] == false);
        d.act(&format!("remove {}", k.name), |s| { s.app.edit_chain(&name, |c| { c.effects.clear(); true }); }, |d| chain(d).1["effects"].as_array().is_none_or(Vec::is_empty));
    }
    println!("{} effects, {settings} settings", kinds.len());
    d.act("all effects off", |s| s.app.post("/app/fx/bypass", json!({"on": true})), |d| d.get("/app/fx")["bypass"] == true);
    d.act("all effects on", |s| s.app.post("/app/fx/bypass", json!({"on": false})), |d| d.get("/app/fx")["bypass"] == false);

    // Clips and the arrangement
    let wav = dir.join("tone.wav");
    tone(&wav);
    let file = wav.to_string_lossy().to_string();
    d.act("add a clip", |s| s.app.post("/app/clips/add", json!({"track": one, "slot": 0, "file": file, "name": "Tone"})), |d| strip(&d.ses(), &one)["clips"][0]["name"] == "Tone");
    d.act("change a clip", |s| s.app.set_clip(&one, 0, json!({"loop": true, "gain": 0.5, "pitch": 3.0})), |d| { let c = strip(&d.ses(), &one)["clips"][0].clone(); c["loop"] == true && near(&c["gain"], 0.5) && near(&c["pitch"], 3.0) });
    d.act("copy a clip", |s| s.app.post("/app/clips/move", json!({"track": one, "slot": 0, "to_track": one, "to_slot": 1, "copy": true})), |d| strip(&d.ses(), &one)["clips"][1]["name"] == "Tone");
    d.act("delete a clip", |s| s.app.post("/app/clips/remove", json!({"track": one, "slot": 1})), |d| strip(&d.ses(), &one)["clips"][1].is_null());
    d.act("name a row", |s| s.app.post("/app/clips/scene/set", json!({"row": 0, "name": "Verse"})), |d| d.ses()["scenes"][0]["name"] == "Verse");
    let clip = ArrClip { id: "drive1".into(), name: "Tone".into(), file: file.clone(), start: 2.0, len: 2.0, ..Default::default() };
    d.act("place a clip in the arrangement", |s| s.app.set_lane(&one, vec![clip]), |d| near(&strip(&d.ses(), &one)["arr"][0]["start"], 2.0));
    d.act("loop", |s| s.app.post("/app/arr/loop", json!({"on": true, "start": 4.0, "len": 8.0})), |d| { let l = d.ses()["arr_loop"].clone(); l["on"] == true && near(&l["start"], 4.0) && near(&l["len"], 8.0) });
    d.act("volume line", |s| s.app.post("/app/arr/auto", json!({"track": one, "param": "vol", "points": [{"b": 0.0, "v": 0.2}, {"b": 4.0, "v": 0.8}]})), |d| strip(&d.ses(), &one)["auto_vol"].as_array().is_some_and(|p| p.len() == 2));

    // Settings and sets
    d.act("a setting", |s| s.app.change("reduce_motion", json!(true)), |d| d.get("/app/settings")["settings"]["reduce_motion"] == true);
    d.act("the setting back", |s| s.app.change("reduce_motion", json!(false)), |d| d.get("/app/settings")["settings"]["reduce_motion"] == false);

    // What a person would see now, on the real engine
    let mut gpu = Gpu::new([1440, 900]);
    for view in ["session", "arrange", "clips", "patch"] {
        d.s.app.saved.view = view.into();
        d.s.app.toasts.clear();
        for _ in 0..40 {
            d.frame();
        }
        let out = d.s.step(1.0 / 30.0);
        gpu.render(&d.s.ctx, out);
        gpu.save(&dir.join(format!("{view}.png"))).unwrap();
    }

    let set = dir.join("drive.etcher").to_string_lossy().to_string();
    let name = |d: &Drive| strip(&d.ses(), &one)["name"].clone();
    d.act("save the set", |s| s.app.post("/app/sets/save_as", json!({"path": set})), |_| Path::new(&set).exists());
    let gone = one.clone();
    d.act("remove a track", |s| s.app.post("/app/session/remove", json!({"strip": gone})), |d| name(d).is_null());
    d.act("remove a return", |s| s.app.post("/app/session/remove", json!({"strip": ret})), |d| strip(&d.ses(), &ret).is_null());
    d.act("open the saved set", |s| s.app.post("/app/sets/open", json!({"path": set})), |d| name(d) == "Drive test" && !strip(&d.ses(), &ret).is_null());
    d.act("start a new set", |s| s.app.post("/app/sets/new", json!({})), |d| name(d).is_null());

    drop(engine);
    println!("\n{} passed, {} failed", d.passed, d.failed.len());
    for f in &d.failed {
        println!("  {f}");
    }
    std::process::exit(!d.failed.is_empty() as i32);
}
