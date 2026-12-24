//! A stand-in engine with a full set, so the interface can be tried, tested and
//! photographed without touching real audio. It answers the same calls the engine does.

use crate::client::{merge, Backend, Method, To, OFFLINE, START_ENGINE};
use crate::model::*;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const KINDS: &str = include_str!("../assets/kinds.json");

/// The engine's own effects, then every one from the shared effects crate.
fn kinds() -> Vec<EffectKind> {
    let mut all: Vec<EffectKind> = serde_json::from_str(KINDS).expect("the effect list is valid");
    let shared: Vec<EffectKind> = serde_json::from_value(json!(etcher_fx::KINDS)).expect("both sides describe effects the same way");
    all.extend(shared);
    all
}

/// Made-up readings for every Spectrum, Tuner and EQ in `list`.
fn screens(chain: &str, list: &[Step], path: &mut Vec<usize>, t: f32, out: &mut Vec<Screen>) {
    use etcher_fx::measure::{hz_at, Shot, POINTS};
    for (i, s) in list.iter().enumerate() {
        path.push(i);
        if matches!(s.kind.as_str(), "spectrum" | "tuner" | "eq8" | "eq-hundred") {
            let hz = 220.0 * 2f32.powf((4.0 + 9.0 * (t * 0.9).sin()) / 1200.0);
            let scale = s.params.get("scale").map_or(0, |v| *v as usize);
            let at = |i: usize| {
                let f = hz_at(scale, i as f32 / (POINTS - 1) as f32);
                let hum = -52.0 - 5.0 * (f / 100.0).log2().abs() + 2.0 * (i as f32 * 0.9 + t * 4.0).sin();
                (1..9).map(|k| -10.0 - 5.0 * k as f32 - 900.0 * (f / (hz * k as f32)).log2().powi(2)).fold(hum, f32::max).max(-140.0)
            };
            let curve: Vec<f32> = if s.kind != "tuner" { (0..POINTS).map(at).collect() } else { vec![] };
            let peaks = if s.params.get("hold").is_some_and(|v| *v >= 0.5) { curve.iter().map(|v| v + 4.0).collect() } else { vec![] };
            let step = if s.id.is_empty() { path.iter().map(usize::to_string).collect::<Vec<_>>().join(".") } else { s.id.clone() };
            out.push(Screen { chain: chain.into(), step, shot: Shot { curve, peaks, hz, db: -15.0 } });
        }
        screens(chain, &s.effects, path, t, out);
        path.pop();
    }
}

/// Made-up movement for LFOs, Envelope Followers and Shapers.
fn moves(chain: &str, list: &[Step], path: &mut Vec<usize>, t: f32, out: &mut Vec<Move>) {
    use etcher_fx::modulate::{curve, NODES};
    for (i, s) in list.iter().enumerate() {
        path.push(i);
        if s.on && crate::moves::has(&s.kind) {
            let phase = (t * 0.5).fract();
            let value = match s.kind.as_str() {
                "shaper" => {
                    let nodes: [f32; NODES] = std::array::from_fn(|i| s.params.get(&format!("p{}", i + 1)).copied().unwrap_or([0.0, 50.0, 100.0, 50.0][i % 4]) / 100.0);
                    curve(&nodes, s.params.get("join").map_or(0, |v| *v as usize), phase)
                }
                "lfo" => 0.5 + 0.5 * (phase * std::f32::consts::TAU).sin(),
                _ => (0.9 * (-4.0 * (t * 2.0).fract()).exp() + 0.05).clamp(0.0, 1.0),
            };
            out.push(Move { chain: chain.into(), step: crate::measure::step_key(path, s), value, phase });
        }
        moves(chain, &s.effects, path, t, out);
        path.pop();
    }
}

#[derive(Clone)]
struct Doc {
    session: Session,
    chains: Vec<Chain>,
}

struct State {
    doc: Doc,
    back: Vec<(String, Doc)>,
    ahead: Vec<(String, Doc)>,
    rev: u64,
    fx_rev: u64,
    running: bool,
    recording: bool,
    bypass: bool,
    fx_muted: bool,
    dirty: bool,
    set_name: String,
    preset: String,
    arr_playing: bool,
    arr_beat: f64,
    settings: Value,
    midi: Value,
    graph: Value,
    host: HostState,
    programs: Vec<Program>,
    mixer: Value,
    windows_open: Vec<(String, Vec<usize>)>,
    calls: Vec<(Method, String)>,
    log: Vec<Value>,
}

pub struct Fake {
    st: Mutex<State>,
    kinds: Vec<EffectKind>,
    t0: Instant,
    /// Not answering until it is started.
    asleep: AtomicBool,
    /// Starting fails with this.
    stuck: Option<String>,
}

fn fx(kind: &str, on: bool) -> Step {
    Step { kind: kind.into(), on, ..Default::default() }
}

fn plug(name: &str, on: bool) -> Step {
    let uid: String = name.bytes().flat_map(|b| [b"0123456789ABCDEF"[(b >> 4) as usize] as char, b"0123456789ABCDEF"[(b & 15) as usize] as char]).take(32).collect();
    Step { kind: "plugin".into(), on, uid, name: name.into(), ..Default::default() }
}

fn rack(label: &str, on: bool, effects: Vec<Step>, macros: &[(&str, f32)]) -> Step {
    Step {
        kind: "group".into(),
        on,
        label: label.into(),
        effects,
        macros: macros.iter().map(|(n, v)| Macro { name: n.to_string(), value: *v, maps: vec![] }).collect(),
        ..Default::default()
    }
}

fn with(mut s: Step, p: &[(&str, f32)]) -> Step {
    s.params = p.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    s
}

/// Gives every step an id, as the engine does.
fn number(list: &mut [Step], n: &mut u32) {
    for s in list {
        if s.id.is_empty() {
            *n += 1;
            s.id = format!("s{n}");
        }
        number(&mut s.effects, n);
    }
}

fn chains() -> Vec<Chain> {
    let mut voice = vec![
        rack("(1-3) Studio Mic + Dynamic Low Shelf", true, vec![plug("Boogex", false), plug("Pro-Q 4", true)], &[("Low shelf", 0.42), ("Body", 0.5), ("Air", 0.35), ("Output", 0.7)]),
        rack("(2-3) AI Noise Suppression (Resource Intensive)", true, vec![plug("Clear", true), plug("Pro-G", true)], &[("Clean up", 0.65), ("Room", 0.2)]),
        rack(
            "(3-3) Equalization & Dynamics 2",
            true,
            vec![plug("Pro-Q 4", true), plug("UADx Avalon VT-737sp Tube Channel Strip", true), plug("Pro-DS", true), with(fx("gate", true), &[("threshold", -52.0)]), with(fx("limiter", true), &[("ceiling", -1.0)])],
            &[("Presence", 0.55), ("Squash", 0.4), ("De-ess", 0.3), ("Gate", 0.25), ("Ceiling", 0.9)],
        ),
        with(fx("eq8", true), &[("b1on", 1.0), ("b1type", 1.0), ("b1freq", 80.0), ("b2on", 1.0), ("b2type", 3.0), ("b2freq", 320.0), ("b2gain", -3.5), ("b2q", 1.2), ("b3on", 1.0), ("b3type", 3.0), ("b3freq", 3400.0), ("b3gain", 2.5), ("b3q", 0.8), ("b4on", 1.0), ("b4type", 5.0), ("b4freq", 11000.0), ("b4gain", 3.0)]),
        rack(
            "Vocal FX Chain",
            true,
            vec![
                fx("looper", false),
                rack("Radio Filter", false, {
                    let mut v = vec![plug("Serum 2 FX", true)];
                    v.extend((0..8).map(|_| plug("OTT", true)));
                    v.push(fx("gate", true));
                    v
                }, &[("Amount", 0.5)]),
                fx("tape-stop", false),
                fx("censor", false),
                fx("reverb", false),
            ],
            &[("Wet", 0.3)],
        ),
    ];
    let more = ["ValhallaSupermassive", "ValhallaVintageVerb", "Little AlterBoy", "Decapitator", "EchoBoy", "Crystallizer", "MicroShift", "Pro-R 2", "Pro-L 2", "Pro-MB", "Saturn 2", "Timeless 3", "Volcano 3", "Portal", "Thermal", "Movement", "RC-20 Retro Color", "Shaperbox 3", "Kickstart 2", "SoundToys FilterFreak 1", "PhaseMistress", "PrimalTap", "Tremolator", "Devil-Loc", "Radiator", "Sie-Q"];
    voice.extend(more.iter().enumerate().map(|(i, n)| plug(n, i % 9 == 8)));
    let lasers = rack("Lasers", true, (1..=14).map(|i| rack(&format!("Laser {i}"), i % 3 == 1, vec![plug("Serum 2", true), fx("delay", i % 2 == 0)], &[("Pitch", 0.5)])).collect(), &[("Charge", 0.2), ("Zap", 0.8), ("Sweep", 0.5), ("Tail", 0.35), ("Grit", 0.6), ("Width", 0.5), ("Fall", 0.1), ("Level", 0.75)]);
    let mk = |name: &str, about: &str, mut effects: Vec<Step>| {
        number(&mut effects, &mut 0);
        Chain { name: name.into(), about: about.into(), effects, ..Default::default() }
    };
    vec![
        mk("Studio Mic", "Microphone clean-up, tone and voice effects.", voice),
        mk("Lasers", "Loud sound effects.", vec![lasers, plug("Align Delay", true)]),
        mk("Media", "", vec![]),
        mk("Voice chat", "Keeps callers from getting too loud.", vec![with(fx("limiter", true), &[("ceiling", -6.0)])]),
        mk("Soundboard", "", vec![fx("width", false)]),
        mk("Headphone return", "Headphone correction.", vec![with(fx("equaliser", true), &[("lowgain", 2.0)]), plug("Pro-Q 4", true)]),
        mk("Speakers return", "Room correction.", vec![plug("Pro-Q 4", true)]),
    ]
}

fn session() -> Session {
    let returns: [(&str, &str, &str, &str, &str); 6] = [
        ("a-game", "A-Game", "sky", "game", ""),
        ("b-phones", "B-HD 650", "blue", "headphones", "Headphone return"),
        ("c-obs", "C-OBS", "mauve", "video", ""),
        ("d-chat", "D-Discord", "lavender", "chat", ""),
        ("e-speakers", "E-Speakers", "blue", "speaker", "Speakers return"),
        ("f-visual", "F-Visualizer", "mauve", "wave", ""),
    ];
    let asio = || Some(Source::Device { device: "asio".into() });
    let sends = |v: [f32; 6]| {
        returns.iter().zip(v).filter(|(_, l)| *l >= 0.0).map(|(r, level)| (r.0.to_string(), Send { level, pre: false, off: false })).collect()
    };
    let clip = |name: &str, mode: &str, looped: bool, color: &str| Some(Clip { name: name.into(), file: format!("{}.wav", name.to_lowercase().replace(' ', "-")), mode: mode.into(), looped, color: color.into(), ..Default::default() });
    let t = |id: &str, name: &str, color: &str, icon: &str, input: &str, fx: &str, s: [f32; 6]| Strip {
        id: id.into(),
        name: name.into(),
        color: color.into(),
        icon: icon.into(),
        input: input.into(),
        from: asio(),
        effects: fx.into(),
        to: "none".into(),
        sends: sends(s),
        ..Default::default()
    };
    let mut tracks = vec![
        t("mic", "Studio Mic", "blue", "mic", "1", "Studio Mic", [0.0, -1.0, 1.0, 1.0, -1.0, 0.7]),
        t("desktop", "Desktop", "mauve", "app", "3/4", "", [-1.0, 1.0, 0.7, -1.0, 1.0, 1.0]),
        t("discord", "Discord", "blue", "chat", "5/6", "Voice chat", [-1.0, 0.8, 0.8, -1.0, 0.5, -1.0]),
        t("media", "Media", "mauve", "music", "7/8", "Media", [-1.0, 0.63, 0.4, -1.0, 0.63, 1.0]),
        t("board", "Soundboard", "blue", "music", "9/10", "Soundboard", [0.5, 0.5, 0.5, 0.5, 0.35, 0.8]),
        t("obs", "OBS", "mauve", "video", "11/12", "", [-1.0, 0.6, -1.0, -1.0, -1.0, -1.0]),
        t("loud", "Loud SFX", "blue", "", "", "Lasers", [0.9, 0.9, 0.9, 0.9, -1.0, -1.0]),
    ];
    tracks[0].mic = Some(true);
    tracks[0].arm = true;
    tracks[2].volume = 0.708;
    tracks[3].volume = 0.5;
    tracks[3].pan = -0.2;
    tracks[6].volume = 3.98;
    tracks[6].from = None;
    tracks[4].clips = vec![clip("Air horn", "trigger", false, "peach"), clip("Rain loop", "toggle", true, "teal"), None, clip("Applause", "gate", false, "yellow")];
    tracks[6].clips = vec![clip("Laser one", "trigger", false, "red"), None, clip("Charge up and release", "repeat", true, "pink")];
    tracks[3].arr = vec![
        ArrClip { id: "a1".into(), name: "Intro bed".into(), file: "intro-bed.wav".into(), start: 0.0, len: 16.0, color: "mauve".into(), ..Default::default() },
        ArrClip { id: "a2".into(), name: "Main theme".into(), file: "main-theme.wav".into(), start: 16.0, len: 32.0, color: "mauve".into(), ..Default::default() },
    ];
    tracks[4].arr = vec![ArrClip { id: "a3".into(), name: "Air horn".into(), file: "air-horn.wav".into(), start: 24.0, len: 4.0, color: "peach".into(), looped: false, ..Default::default() }];
    tracks[3].auto_vol = vec![AutoPoint { b: 0.0, v: 0.2 }, AutoPoint { b: 8.0, v: 0.8 }, AutoPoint { b: 40.0, v: 0.8 }, AutoPoint { b: 48.0, v: 0.0 }];
    let rets = returns
        .iter()
        .map(|(id, name, color, icon, fx)| Strip {
            id: id.to_string(),
            name: name.to_string(),
            color: color.to_string(),
            icon: icon.to_string(),
            effects: fx.to_string(),
            to: match *id {
                "b-phones" => "master".into(),
                "a-game" => "device:Etcher Game".into(),
                "c-obs" => "device:Etcher OBS".into(),
                "d-chat" => "device:Etcher Discord".into(),
                "e-speakers" => "device:Speakers (USB Audio)".into(),
                _ => "device:Etcher Visualizer".into(),
            },
            mute: *id == "e-speakers",
            ..Default::default()
        })
        .collect();
    Session {
        version: 1,
        tracks,
        returns: rets,
        groups: vec![],
        master: Strip { id: MAIN.into(), name: "Main".into(), to: "device:Headphones (USB Audio)".into(), ..Default::default() },
        routing: json!({}),
        scenes: vec![Scene { name: "Opening".into(), color: "".into() }, Scene { name: "Break".into(), color: "green".into() }, Scene::default(), Scene { name: "Ending".into(), color: "".into() }],
        arr_loop: ArrLoop { on: true, start: 16.0, len: 16.0 },
    }
}

fn default_settings() -> Value {
    json!({"accent":"theme","accent2":"theme","asio_device":"USB Audio ASIO","asio_sample_rate":0,"autosave":false,"beat_repeat_history_ms":2500,"clip_poll_ms":800,"close_to_tray":true,"cue_device":"","dark_theme":"mocha","density":"comfy","exclusive_mode":false,"font":"mono","font_name":"","latency_ms":20,"light_theme":"latte","looper_max_ms":20000,"material":"acrylic","meter_fall":"normal","meter_hold":"short","minimize_to_tray":true,"mode":"dark","page_tick_ms":150,"parallel_mix":true,"pdc_on":false,"plugin_cap":200,"plugin_sleep_s":30,"plugin_unload_off":false,"radius":"round","radius_px":12,"reduce_motion":false,"scale":100,"sets_poll_ms":3000,"solo_exclusive":false,"start_hidden":false,"start_routing":true,"start_with_windows":true,"tempo_bpm":120,"tint":0.62,"titlebar":"native","toast_len":"normal","undo_depth":100,"version":1,"vst2_custom_dir":"","vst2_custom_on":false,"vst3_custom_dir":"","vst3_custom_on":false,"vst3_system_folders":true,"zoom":100})
}

impl Default for Fake {
    fn default() -> Self {
        Fake::new()
    }
}

impl Fake {
    /// An engine that does not answer until it is started, or that fails to start with `stuck`.
    pub fn asleep(stuck: Option<&str>) -> Fake {
        Fake { asleep: AtomicBool::new(true), stuck: stuck.map(Into::into), ..Fake::new() }
    }

    pub fn new() -> Fake {
        let own = |id: &str, name: &str, kind: &str| OwnDevice { id: id.into(), name: name.into(), kind: kind.into(), attached: true, endpoint_id: format!("{{0.0.0}}.{id}"), channels: 2, rate: 48000, xruns: 0 };
        let prog = |pid, exe: &str, name: &str, out: Option<&str>| Program { pid, exe: exe.into(), name: name.into(), icon_png_base64: None, output_device: out.map(Into::into), input_device: None };
        Fake {
            st: Mutex::new(State {
                doc: Doc { session: session(), chains: chains() },
                back: vec![],
                ahead: vec![],
                rev: 1,
                fx_rev: 1,
                running: true,
                recording: false,
                bypass: false,
                fx_muted: false,
                dirty: false,
                set_name: "Streaming set".into(),
                preset: "A".into(),
                arr_playing: false,
                arr_beat: 0.0,
                settings: default_settings(),
                midi: json!({"channel":0,"feedback":"","port":"Launchkey Mini MK4","map":[{"channel":1,"label":"Pad 1","note":36,"target":{"do":"strip","strip":"mic","what":"mute"}},{"channel":1,"label":"Knob 1","cc":21,"range":[0,1],"target":{"do":"level","strip":"media","what":"volume"}}]}),
                graph: json!({"rev":1,"sig":"1","session_unsaved":false,
                    "inputs":(0..6).map(|i|json!({"id":format!("asio:{}",i*2+1),"name":format!("Input {}/{}",i*2+1,i*2+2),"device":"USB Audio ASIO","channels":2})).collect::<Vec<_>>(),
                    "outputs":(["Speakers","Headphones","Etcher Game","Etcher OBS","Etcher Discord"].iter().map(|n|json!({"id":format!("out:{n}"),"name":n,"device":n,"channels":2})).collect::<Vec<_>>()),
                    "crosspoints":[{"id":"x1","from":"asio:1","from_channel":1,"to":"out:Etcher Discord","to_channel":1,"gain":1.0,"muted":false,"phase_invert":false},{"id":"x2","from":"asio:1","from_channel":1,"to":"out:Etcher Discord","to_channel":2,"gain":1.0,"muted":false,"phase_invert":false},{"id":"x3","from":"asio:3","from_channel":1,"to":"out:Headphones","to_channel":1,"gain":0.7,"muted":false,"phase_invert":false}]}),
                host: HostState { driver: "ready".into(), devices: vec![own("game", "Etcher Game", "playback"), own("obs", "Etcher OBS", "recording"), own("discord", "Etcher Discord", "recording"), own("visual", "Etcher Visualizer", "playback")], ..Default::default() },
                programs: vec![prog(4120, "discord.exe", "Discord", None), prog(8831, "obs64.exe", "OBS Studio", None), prog(9912, "spotify.exe", "Spotify", Some("visual")), prog(5521, "zen.exe", "Zen Browser", None), prog(1204, "steam.exe", "Steam", Some("game"))],
                mixer: json!({"devices":[{"id":"hp","name":"Headphones (USB Audio)","flow":"render","default":true,"muted":false,"volume":0.8,"peak":0.3,"apps":[{"key":"spotify","name":"Spotify","muted":false,"peak":0.3,"playing":true,"volume":0.6},{"key":"zen","name":"Zen Browser","muted":false,"peak":0.0,"playing":false,"volume":1.0}]},{"id":"sp","name":"Speakers (USB Audio)","flow":"render","default":false,"muted":true,"volume":0.5,"peak":0.0,"apps":[]}]}),
                windows_open: vec![],
                calls: vec![],
                log: vec![json!({"id":1,"ms":0,"area":"engine","level":"info","msg":"Sound engine started at 48000 Hz"}), json!({"id":2,"ms":120,"area":"plug-ins","level":"info","msg":"52 plug-ins loaded"}), json!({"id":3,"ms":900,"area":"plug-ins","level":"warn","msg":"Clear reports 2048 samples of delay"})],
            }),
            kinds: kinds(),
            t0: Instant::now(),
            asleep: AtomicBool::new(false),
            stuck: None,
        }
    }

    /// Every write this stand-in received, in order.
    pub fn writes(&self) -> Vec<String> {
        self.st.lock().unwrap().calls.iter().filter(|c| c.0 != Method::Get).map(|c| c.1.clone()).collect()
    }

    pub fn session(&self) -> Session {
        self.st.lock().unwrap().doc.session.clone()
    }

    pub fn chain(&self, name: &str) -> Option<Chain> {
        self.st.lock().unwrap().doc.chains.iter().find(|c| c.name == name).cloned()
    }

    /// Meter levels at `t` seconds; the same time always gives the same picture.
    pub fn frame_at(&self, t: f32) -> MeterFrame {
        let st = self.st.lock().unwrap();
        let s = &st.doc.session;
        let level = |i: usize, st: &Strip| {
            let base = match st.id.as_str() {
                "mic" => 0.42,
                "desktop" => 0.55,
                "media" => 0.6,
                "loud" => 0.08,
                "obs" => 0.0,
                _ => 0.25,
            };
            let f = i as f32;
            let w = (t * (2.1 + f * 0.37) + f).sin() * 0.5 + (t * (5.3 + f * 0.21)).sin() * 0.3;
            let v = if st.mute || !(st_running(st)) { 0.0 } else { (base * (1.0 + 0.6 * w)).max(0.0) * st.volume.min(1.3) };
            [v, v * (0.86 + 0.1 * (t * 3.0 + f).cos())]
        };
        fn st_running(_: &Strip) -> bool {
            true
        }
        let strips = s
            .tracks
            .iter()
            .chain(&s.returns)
            .chain(&s.groups)
            .chain([&s.master])
            .enumerate()
            .map(|(i, x)| MeterStrip {
                id: x.id.clone(),
                peak: if st.running { level(i, x) } else { [0.0; 2] },
                reduction: if x.effects.is_empty() { 0.0 } else { 2.0 + 2.0 * (t * 2.0).sin() },
                slot: if x.id == "board" { 1 } else { -1 },
                pos: (t * 0.2).fract(),
                perf: 0.012 * x.effects.len() as f32 / 6.0,
                loud: if st.running && !x.mute && x.id != "obs" { -16.0 + 1.5 * (t * 0.4 + i as f32).sin() } else { -70.0 },
            })
            .collect();
        let (mut shown, mut moving) = (vec![], vec![]);
        for c in st.doc.chains.iter().filter(|_| st.running) {
            screens(&c.name, &c.effects, &mut vec![], t, &mut shown);
            moves(&c.name, &c.effects, &mut vec![], t, &mut moving);
        }
        MeterFrame { running: st.running, sig: st.rev.to_string(), fx_rev: st.fx_rev, strips, screens: shown, moves: moving }
    }

    fn view(&self, st: &State) -> Value {
        let s = &st.doc.session;
        let live: Vec<Value> = s.order().iter().map(|id| json!({"id":id,"comp_ms":if id=="mic"{42.7}else{0.0},"detail":"","perf":0.01,"state":if st.running{"live"}else{"stopped"}})).collect();
        json!({"session":s,"running":st.running,"recording":st.recording,"rev":st.rev,"error":null,"chains":st.doc.chains.iter().map(|c|c.name.clone()).collect::<Vec<_>>(),
            "live":{"block":256,"clock":"USB Audio ASIO","delay_ms":21.3,"glitches":{"in_gaps":0,"asio_in_drops":0,"out_underruns":0,"chain_skips":0,"late_starts":3,"worst_chain":"","worst_tick_ms":2.1},"rate":48000,"strips":live}})
    }

    fn fx_view(&self, st: &State) -> Value {
        json!({"active":st.preset,"bypass":st.bypass,"muted":st.fx_muted,"fx_rev":st.fx_rev,"chains":st.doc.chains,"kinds":self.kinds,
            "presets":(["A","B","C","D","E"].iter().map(|k|json!({"key":k,"name":format!("Chain {k}"),"about":""})).collect::<Vec<_>>())})
    }

    fn plugins(&self, st: &State) -> Value {
        let mut live = vec![];
        fn walk(chain: &str, list: &[Step], path: &mut Vec<usize>, out: &mut Vec<Value>) {
            for (i, s) in list.iter().enumerate() {
                path.push(i);
                if s.is_plugin() {
                    let n = s.name.bytes().map(|b| b as u32).sum::<u32>();
                    let heavy = s.name == "Clear";
                    out.push(json!({"chain":chain,"path":path,"name":s.name,"uid":s.uid,"editor":true,"loaded":true,"loading":false,"failed":false,"error":"","warning":"",
                        "latency":if heavy {2048} else if n % 5 == 0 {64} else {0},"params":n % 180 + 8,"rate":48000,
                        "cost":if !s.on {0.0} else if heavy {0.118} else {0.002 + (n % 37) as f32 / 2400.0},"parked":!s.on}));
                }
                walk(chain, &s.effects, path, out);
                path.pop();
            }
        }
        for c in &st.doc.chains {
            walk(&c.name, &c.effects, &mut vec![], &mut live);
        }
        let mut plugins: Vec<Value> = ["Pro-Q 4", "Pro-C 2", "Pro-DS", "Pro-G", "Pro-L 2", "Pro-MB", "Pro-R 2", "Saturn 2", "Timeless 3", "Volcano 3"].iter().map(|n| json!({"name":n,"vendor":"FabFilter","category":"Fx|EQ","uid":plug(n,true).uid,"path":""})).collect();
        for (v, n, c) in [("Valhalla DSP", "ValhallaSupermassive", "Fx|Reverb"), ("Valhalla DSP", "ValhallaVintageVerb", "Fx|Reverb"), ("Supertone", "Clear", "Fx|Restoration"), ("Xfer Records", "OTT", "Fx|Dynamics"), ("Xfer Records", "Serum 2 FX", "Fx"), ("Xfer Records", "Serum 2", "Instrument|Synth"), ("Voxengo", "Boogex", "Fx|Distortion"), ("Universal Audio (UADx)", "UADx Avalon VT-737sp Tube Channel Strip", "Fx|Channel Strip")] {
            plugins.push(json!({"name":n,"vendor":v,"category":c,"uid":plug(n,true).uid,"path":""}));
        }
        plugins.extend((1..=700).map(|i| json!({"name":format!("Studio Tool {i}"),"vendor":"Sample Vendor","category":"Fx","uid":format!("{i:032X}"),"path":""})));
        json!({"error":null,"scanning":false,"live":live,"plugins":plugins})
    }

    fn remember(st: &mut State, what: &str) {
        st.back.push((what.into(), st.doc.clone()));
        if st.back.len() > 100 {
            st.back.remove(0);
        }
        st.ahead.clear();
        st.dirty = true;
        st.rev += 1;
    }

    fn get(&self, path: &str) -> Result<Value, String> {
        let (p, q) = path.split_once('?').unwrap_or((path, ""));
        let mut guard = self.st.lock().unwrap();
        let st = &mut *guard;
        let arg = |k: &str| q.split('&').find_map(|x| x.strip_prefix(k)?.strip_prefix('=')).unwrap_or("");
        Ok(match p {
            "/app/session" => self.view(st),
            "/app/fx" => self.fx_view(st),
            "/app/plugins" => self.plugins(st),
            "/app/state" => json!({"version":"0.9.0","routing":{"running":st.running,"since_s":4210,"error":null},"midi":"Launchkey Mini MK4"}),
            "/app/sets" => json!({"current":{"name":st.set_name,"path":format!("C:/Sets/{}.json",st.set_name),"dirty":st.dirty},"default_exists":true,"dir":"C:/Sets","recent":[{"name":"Streaming set","path":"C:/Sets/Streaming set.json"},{"name":"Quiet night","path":"C:/Sets/Quiet night.json"}]}),
            "/app/undo/history" => json!({"back":st.back.iter().rev().map(|x|json!(x.0)).collect::<Vec<_>>(),"back_count":st.back.len(),"ahead":st.ahead.iter().rev().map(|x|json!(x.0)).collect::<Vec<_>>(),"ahead_count":st.ahead.len()}),
            "/app/settings" => json!({"settings":st.settings,"version":"0.9.0","settings_file":"C:/Etcher/settings.json","session_file":"C:/Etcher/session.json","recordings_dir":"C:/Etcher/Recordings","plugin_folders":{"vst2":[],"vst2_custom_found":false,"vst3":[],"vst3_custom_found":false,"vst3_system":["C:/Program Files/Common Files/VST3"]},"autostart":true,"shell":true,"system_light":false,"exclusive_refused":[],"session_unsaved":st.dirty,"broken_aside":null}),
            "/app/devices" => json!({"asio_device":"USB Audio ASIO","asio_drivers":["USB Audio ASIO","FlexASIO"],
                "devices":[{"id":"hp","name":"Headphones (USB Audio)","flow":"render","channels":2,"rate":48000,"default":true},{"id":"sp","name":"Speakers (USB Audio)","flow":"render","channels":2,"rate":48000,"default":false},{"id":"tv","name":"TV (HDMI)","flow":"render","channels":8,"rate":48000,"default":false},{"id":"mic","name":"Microphone (USB Audio)","flow":"capture","channels":1,"rate":48000,"default":true},{"id":"cam","name":"Webcam microphone","flow":"capture","channels":2,"rate":48000,"default":false}],
                "paths":{"inputs":((0..6).map(|i|{let n=["Studio Mic","Desktop","Discord","Media","Soundboard","OBS"][i];json!({"name":n,"first":i*2+1,"count":2})}).collect::<Vec<_>>()),"outputs":[{"name":"Monitor","first":1,"count":2}]}}),
            "/app/apps" => json!({"apps":[]}),
            "/app/mixer" => st.mixer.clone(),
            "/app/graph" => st.graph.clone(),
            "/app/vdev" => json!({"assigned":{},"driver":true,"endpoints":[]}),
            "/app/routes" => json!({"routes":[]}),
            "/app/health" => json!({"checks":[{"id":"engine","title":"Sound engine","detail":"Running at 48000 Hz with 256-sample blocks.","grade":"ok"},{"id":"plugins","title":"Plug-ins","detail":"52 of 52 loaded.","grade":"ok"},{"id":"load","title":"Sound work per block","detail":"3% of the time available.","grade":"ok"},{"id":"delay","title":"Longest plug-in delay","detail":"Clear adds 42.7 ms to Studio Mic.","grade":"info"}]}),
            "/app/log" => {
                let after: u64 = arg("after").parse().unwrap_or(0);
                json!({"entries":st.log.iter().filter(|e|e["id"].as_u64().unwrap_or(0)>after).collect::<Vec<_>>(),"next":st.log.len(),"epoch":1,"dropped":0})
            }
            "/app/midi" => json!({"config":st.midi,"inputs":["Launchkey Mini MK4","Stream Deck"],"outputs":["Launchkey Mini MK4"],"status":"listening on Launchkey Mini MK4","feedback":"lights on Launchkey Mini MK4","feedback_port":"Launchkey Mini MK4","lit":[true,null],"lights_sent":4,"last":{"channel":1,"cc":22,"at":1}}),
            "/app/midi/ports" => json!({"ports":["Launchkey Mini MK4","Stream Deck"]}),
            "/app/midi/learn" => json!({"last":{"channel":1,"cc":22,"at":1}}),
            "/app/arr/live" => json!({"arr":{"beat":st.arr_beat,"playing":st.arr_playing,"marker":0.0},"rev":st.rev,"running":st.running,"tempo":120.0}),
            "/app/clips/live" => json!({"play":"board:1","rev":st.rev}),
            "/app/clips/wave" | "/app/arr/wave" => {
                let seed = q.bytes().map(|b| b as u32).sum::<u32>() as f32;
                json!({"peaks":(0..400).map(|i|{let x=i as f32/400.0;((x*37.0+seed).sin().abs()*0.6+(x*131.0).sin().abs()*0.4)*(1.0-x*0.6)}).collect::<Vec<f32>>(),"seconds":3.2})
            }
            "/app/editor/files" => json!({"dir":"C:/Etcher/Audio","files":[{"name":"air-horn.wav","seconds":1.2,"bytes":230400},{"name":"rain-loop.wav","seconds":8.0,"bytes":1536000},{"name":"applause.wav","seconds":3.4,"bytes":652800},{"name":"laser-one.wav","seconds":0.6,"bytes":115200}]}),
            _ => return Err(format!("Nothing answers {p}")),
        })
    }

    fn device_host(&self, m: Method, path: &str, b: &Value) -> Result<Value, String> {
        let mut st = self.st.lock().unwrap();
        let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
        match (m, path) {
            (Method::Get, "/state") => {}
            (Method::Get, "/programs") => return Ok(json!(st.programs)),
            (Method::Post, "/device") => {
                let (id, name) = (s("id"), s("name"));
                if id.is_empty() || name.trim().is_empty() {
                    return Err("A device needs a name".into());
                }
                if let Some(d) = st.host.devices.iter_mut().find(|d| d.id == id) {
                    d.name = name;
                } else {
                    st.host.devices.push(OwnDevice { endpoint_id: format!("{{0.0.0}}.{id}"), id, name, kind: s("kind"), attached: true, channels: 2, rate: 48000, xruns: 0 });
                }
            }
            (Method::Post, "/device/remove") => {
                let id = s("id");
                st.host.devices.retain(|d| d.id != id);
            }
            (Method::Post, "/program") => {
                let (exe, dev) = (s("exe"), b["device_id"].as_str().map(String::from));
                let input = b["direction"] == "input";
                let Some(p) = st.programs.iter_mut().find(|p| p.exe == exe) else { return Err("That program has closed".into()) };
                *(if input { &mut p.input_device } else { &mut p.output_device }) = dev;
                return Ok(json!(st.programs));
            }
            (Method::Post, "/start") => {}
            (Method::Post, "/setup" | "/install") => st.host.driver = "ready".into(),
            _ => return Err(format!("Nothing answers {path}")),
        }
        Ok(json!(st.host))
    }

    fn write(&self, m: Method, path: &str, b: &Value) -> Result<Value, String> {
        let mut guard = self.st.lock().unwrap();
        let st = &mut *guard;
        let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
        let n = |k: &str| b[k].as_u64().map(|v| v as usize);
        let track = |ses: &Session, id: &str| ses.tracks.iter().position(|t| t.id == id).ok_or_else(|| "No such track".to_string());
        fn slot(t: &mut Strip, i: usize) -> &mut Option<Clip> {
            if t.clips.len() <= i {
                t.clips.resize(i + 1, None);
            }
            &mut t.clips[i]
        }
        let fresh = |ses: &Session, stem: &str| (1..).map(|i| format!("{stem}-{i}")).find(|x| ses.kind(x).is_none()).unwrap();
        match path {
            "/app/session/set" => {
                let id = s("strip");
                let mut c = b.as_object().cloned().unwrap_or_default();
                for k in ["strip", "seq", "solo_alone"] {
                    c.remove(k);
                }
                let cur = st.doc.session.strip(&id).ok_or("No such strip")?.clone();
                let mut v = json!(cur);
                for k in ["mute", "solo", "arm", "monitor"] {
                    if c.get(k).is_some_and(|x| x == "toggle") {
                        c.insert(k.into(), json!(!v[k].as_bool().unwrap_or(false)));
                    }
                }
                if let Some(Value::Object(x)) = c.get("sends") {
                    let gone: Vec<String> = x.iter().filter(|(_, v)| v.is_null()).map(|(k, _)| k.clone()).collect();
                    for g in gone {
                        v["sends"].as_object_mut().map(|o| o.remove(&g));
                        c["sends"].as_object_mut().map(|o| o.remove(&g));
                    }
                }
                merge(&mut v, Value::Object(c.clone()));
                let next: Strip = serde_json::from_value(v).map_err(|e| e.to_string())?;
                Self::remember(st, &format!("Change {}", cur.name));
                let on = next.solo;
                *st.doc.session.strip_mut(&id).unwrap() = next;
                if b["solo_alone"] == true && on {
                    for t in st.doc.session.tracks.iter_mut().chain(&mut st.doc.session.returns).filter(|t| t.id != id) {
                        t.solo = false;
                    }
                }
            }
            "/app/session/add" => {
                let kind = s("kind");
                if !["", "track", "midi", "return"].contains(&kind.as_str()) {
                    return Err("kind is track, midi or return".into());
                }
                let midi = kind == "midi";
                let ret = kind == "return";
                let id = fresh(&st.doc.session, if ret { "return" } else { "track" });
                Self::remember(st, "Insert track");
                let ses = &mut st.doc.session;
                let count = ses.tracks.len() + 1;
                let name = if !s("name").is_empty() { s("name") } else if ret { format!("{}-Return", letter(ses.returns.len())) } else if midi { format!("{count} MIDI") } else { format!("{count} Audio") };
                let from = serde_json::from_value(b["from"].clone()).ok();
                let x = Strip { id: id.clone(), name, kind: if midi { "midi".into() } else { "audio".into() }, from, input: s("input"), effects: s("effects"), to: if s("to").is_empty() { "master".into() } else { s("to") }, color: STRIP[count % STRIP.len()].into(), ..Default::default() };
                if ret { ses.returns.push(x) } else { ses.tracks.push(x) }
                let mut v = self.view(st);
                v["id"] = json!(id);
                return Ok(v);
            }
            "/app/session/remove" => {
                let id = s("strip");
                let k = st.doc.session.kind(&id).ok_or("No such strip")?;
                if k == Kind::Main {
                    return Err("Main cannot be removed".into());
                }
                Self::remember(st, "Delete track");
                let ses = &mut st.doc.session;
                ses.tracks.retain(|t| t.id != id);
                ses.returns.retain(|t| t.id != id);
                ses.groups.retain(|t| t.id != id);
                for t in &mut ses.tracks {
                    t.sends.remove(&id);
                    if t.group.as_deref() == Some(&id) {
                        t.group = None;
                    }
                }
            }
            "/app/session/duplicate" => {
                let id = s("strip");
                let new = fresh(&st.doc.session, &format!("{id}-copy"));
                Self::remember(st, "Duplicate track");
                let ses = &mut st.doc.session;
                let list = if ses.returns.iter().any(|t| t.id == id) { &mut ses.returns } else { &mut ses.tracks };
                let i = list.iter().position(|t| t.id == id).ok_or("No such track")?;
                let mut c = list[i].clone();
                c.id = new.clone();
                c.name = format!("{} copy", c.name);
                list.insert(i + 1, c);
                let mut v = self.view(st);
                v["id"] = json!(new);
                return Ok(v);
            }
            "/app/session/move" => {
                let (id, to) = (s("strip"), n("index").unwrap_or(0));
                Self::remember(st, "Move track");
                let ses = &mut st.doc.session;
                if ses.groups.iter().any(|g| g.id == id) {
                    let (mem, mut rest): (Vec<_>, Vec<_>) = ses.tracks.drain(..).partition(|t| t.group.as_deref() == Some(&id));
                    let at = to.min(rest.len());
                    rest.splice(at..at, mem);
                    ses.tracks = rest;
                } else {
                    let list = if ses.returns.iter().any(|t| t.id == id) { &mut ses.returns } else { &mut ses.tracks };
                    let i = list.iter().position(|t| t.id == id).ok_or("No such track")?;
                    let t = list.remove(i);
                    let at = to.min(list.len());
                    list.insert(at, t);
                }
            }
            "/app/session/group" => {
                let ids: Vec<String> = serde_json::from_value(b["strips"].clone()).unwrap_or_default();
                let first = track(&st.doc.session, ids.first().ok_or("Pick some tracks first")?)?;
                let id = fresh(&st.doc.session, "group");
                Self::remember(st, "Group tracks");
                let ses = &mut st.doc.session;
                ses.groups.push(Strip { id: id.clone(), name: "Group".into(), color: "teal".into(), ..Default::default() });
                let (mut mem, mut rest): (Vec<_>, Vec<_>) = ses.tracks.drain(..).partition(|t| ids.contains(&t.id));
                mem.iter_mut().for_each(|t| t.group = Some(id.clone()));
                let at = first.min(rest.len());
                rest.splice(at..at, mem);
                ses.tracks = rest;
                let mut v = self.view(st);
                v["id"] = json!(id);
                return Ok(v);
            }
            "/app/session/ungroup" => {
                Self::remember(st, "Ungroup");
                let (g, one) = (s("group"), s("strip"));
                let ses = &mut st.doc.session;
                for t in &mut ses.tracks {
                    if (!g.is_empty() && t.group.as_deref() == Some(&g)) || t.id == one {
                        t.group = None;
                    }
                }
                let used: Vec<String> = ses.tracks.iter().filter_map(|t| t.group.clone()).collect();
                ses.groups.retain(|x| used.contains(&x.id));
            }
            "/app/patch/set" => {
                let i = track(&st.doc.session, &s("from"))?;
                Self::remember(st, "Change routing");
                let to = s("to");
                let t = &mut st.doc.session.tracks[i];
                if to == MAIN || to.starts_with("device:") {
                    t.to = if b["level"].as_f64() == Some(0.0) { "none".into() } else { to };
                } else if b["level"].is_null() || b["level"].as_f64() == Some(0.0) {
                    t.sends.remove(&to);
                } else {
                    t.sends.entry(to).or_default().level = b["level"].as_f64().unwrap() as f32;
                }
            }
            "/app/record" => {
                if !st.doc.session.tracks.iter().chain(&st.doc.session.returns).any(|t| t.arm) {
                    return Err("Arm a track first".into());
                }
                st.recording = b["on"].as_bool().unwrap_or(!st.recording);
            }
            "/app/fx/effect" => {
                let chain = s("chain");
                let mut path: Vec<usize> = serde_json::from_value(b["path"].clone()).unwrap_or_default();
                let c = st.doc.chains.iter().find(|c| c.name == chain).ok_or("No such chain")?;
                if path.is_empty() {
                    path = find_step(&c.effects, &s("step_id")).ok_or("No such effect")?;
                }
                c.at(&path).ok_or("No such effect")?;
                Self::remember(st, "Change effect");
                let x = st.doc.chains.iter_mut().find(|c| c.name == chain).unwrap().at_mut(&path).unwrap();
                match &b["on"] {
                    Value::Bool(v) => x.on = *v,
                    Value::String(_) => x.on = !x.on,
                    _ => {}
                }
                for (k, v) in b["params"].as_object().into_iter().flatten() {
                    let num = v.as_f64().unwrap_or(0.0) as f32;
                    if let Some(i) = k.strip_prefix("macro").and_then(|i| i.parse::<usize>().ok()) {
                        while x.macros.len() < i {
                            x.macros.push(Macro::default());
                        }
                        x.macros[i - 1].value = num;
                    } else if v == "toggle" {
                        let p = x.params.entry(k.clone()).or_default();
                        *p = if *p > 0.5 { 0.0 } else { 1.0 };
                    } else {
                        x.params.insert(k.clone(), num);
                    }
                }
                st.fx_rev += 1;
                return Ok(self.fx_view(st));
            }
            "/app/fx/chains" => {
                let mut next: Vec<Chain> = serde_json::from_value(b["chains"].clone()).map_err(|e| e.to_string())?;
                Self::remember(st, "Change devices");
                for c in &mut next {
                    let mut top = 1000 * (st.fx_rev as u32 + 1);
                    number(&mut c.effects, &mut top);
                }
                st.doc.chains = next;
                st.fx_rev += 1;
                return Ok(self.fx_view(st));
            }
            "/app/fx/bypass" => st.bypass = b["on"].as_bool().unwrap_or(!st.bypass),
            "/app/fx/mute" => st.fx_muted = b["on"].as_bool().unwrap_or(!st.fx_muted),
            "/app/fx/preset/apply" => {
                st.preset = s("key");
                st.fx_rev += 1;
                return Ok(self.fx_view(st));
            }
            "/app/plugins/open" => {
                let p = serde_json::from_value(b["path"].clone()).unwrap_or_default();
                st.windows_open.push((s("chain"), p));
                return Ok(json!({"ok":true}));
            }
            "/app/clips/add" | "/app/clips/set" | "/app/clips/remove" | "/app/clips/move" => {
                let i = track(&st.doc.session, &s("track"))?;
                let at = n("slot").or_else(|| st.doc.session.tracks[i].clips.iter().position(|c| c.is_none())).unwrap_or(st.doc.session.tracks[i].clips.len());
                Self::remember(st, "Change clip");
                let ses = &mut st.doc.session;
                match path {
                    "/app/clips/add" => {
                        let file = s("file");
                        let stem = file.rsplit(['/', '\\']).next().unwrap_or("").trim_end_matches(".wav").to_string();
                        let name = if s("name").is_empty() { stem } else { s("name") };
                        *slot(&mut ses.tracks[i], at) = Some(Clip { name, file, ..Default::default() });
                    }
                    "/app/clips/remove" => *slot(&mut ses.tracks[i], at) = None,
                    "/app/clips/move" => {
                        let j = if s("to_track").is_empty() { i } else { track(ses, &s("to_track"))? };
                        let c = if b["copy"] == true { slot(&mut ses.tracks[i], at).clone() } else { slot(&mut ses.tracks[i], at).take() };
                        *slot(&mut ses.tracks[j], n("to_slot").unwrap_or(0)) = c;
                    }
                    _ => {
                        let cur = slot(&mut ses.tracks[i], at);
                        let mut v = json!(cur.as_ref().ok_or("That slot is empty")?);
                        let mut c = b.clone();
                        for k in ["track", "slot"] {
                            c.as_object_mut().unwrap().remove(k);
                        }
                        merge(&mut v, c);
                        *cur = Some(serde_json::from_value(v).map_err(|e| e.to_string())?);
                    }
                }
            }
            "/app/clips/press" | "/app/clips/release" | "/app/clips/stop" | "/app/clips/scene" => return Ok(json!({"ok":true})),
            "/app/clips/scene/set" | "/app/clips/scene/insert" | "/app/clips/scene/duplicate" | "/app/clips/scene/remove" => {
                let r = n("row").unwrap_or(0);
                Self::remember(st, "Change scenes");
                let ses = &mut st.doc.session;
                if ses.scenes.len() <= r {
                    ses.scenes.resize(r + 1, Scene::default());
                }
                match path.rsplit('/').next().unwrap() {
                    "set" => {
                        if let Some(v) = b["name"].as_str() { ses.scenes[r].name = v.into() }
                        if let Some(v) = b["color"].as_str() { ses.scenes[r].color = v.into() }
                    }
                    "remove" => {
                        ses.scenes.remove(r);
                        ses.tracks.iter_mut().filter(|t| t.clips.len() > r).for_each(|t| { t.clips.remove(r); });
                    }
                    k => {
                        let dup = k == "duplicate";
                        let sc = if dup { ses.scenes[r].clone() } else { Scene::default() };
                        ses.scenes.insert(r + 1, sc);
                        for t in ses.tracks.iter_mut().filter(|t| t.clips.len() > r) {
                            let c = if dup { t.clips[r].clone() } else { None };
                            t.clips.insert(r + 1, c);
                        }
                    }
                }
            }
            "/app/arr/set" => {
                Self::remember(st, "Change arrangement");
                for (id, v) in b["lanes"].as_object().into_iter().flatten() {
                    let i = track(&st.doc.session, id)?;
                    st.doc.session.tracks[i].arr = serde_json::from_value(v.clone()).map_err(|e| e.to_string())?;
                }
            }
            "/app/arr/auto" => {
                let i = track(&st.doc.session, &s("track"))?;
                Self::remember(st, "Change automation");
                let p = serde_json::from_value(b["points"].clone()).map_err(|e| e.to_string())?;
                let t = &mut st.doc.session.tracks[i];
                if b["param"] == "pan" { t.auto_pan = p } else { t.auto_vol = p }
            }
            "/app/arr/loop" => {
                Self::remember(st, "Change loop");
                let l = &mut st.doc.session.arr_loop;
                if let Some(v) = b["on"].as_bool() { l.on = v }
                if let Some(v) = b["start"].as_f64() { l.start = v }
                if let Some(v) = b["len"].as_f64() { l.len = v }
            }
            "/app/arr/transport" => {
                match s("do").as_str() {
                    "play" => st.arr_playing = true,
                    "toggle" => st.arr_playing = !st.arr_playing,
                    "seek" => st.arr_beat = b["beat"].as_f64().unwrap_or(0.0),
                    "back" => st.arr_beat = 0.0,
                    _ => st.arr_playing = false,
                }
                return Ok(json!({"arr":{"beat":st.arr_beat,"playing":st.arr_playing},"tempo":120.0}));
            }
            "/app/graph/point" => {
                let list = st.graph["crosspoints"].as_array_mut().unwrap();
                let same = |x: &Value| ["from", "from_channel", "to", "to_channel"].iter().all(|k| x[*k] == b[*k]);
                let at = list.iter().position(same);
                if b["clear"] == true {
                    if let Some(i) = at { list.remove(i); }
                } else if let Some(i) = at {
                    merge(&mut list[i], b.clone());
                } else {
                    let mut x = json!({"id":format!("x{}",list.len()+10),"gain":1.0,"muted":false,"phase_invert":false});
                    merge(&mut x, b.clone());
                    list.push(x);
                }
                return Ok(st.graph.clone());
            }
            "/app/graph" if m == Method::Put => {
                merge(&mut st.graph, b.clone());
                return Ok(st.graph.clone());
            }
            "/app/sets/save" => st.dirty = false,
            "/app/sets/save_as" | "/app/sets/open" => {
                st.set_name = s("path").rsplit(['/', '\\']).next().unwrap_or("").trim_end_matches(".json").into();
                st.dirty = false;
            }
            "/app/sets/new" => {
                Self::remember(st, "New set");
                let ses = &mut st.doc.session;
                ses.tracks.clear();
                ses.groups.clear();
                ses.returns.truncate(2);
                st.set_name = "Untitled".into();
            }
            "/app/undo" | "/app/redo" => {
                let undo = path.ends_with("undo");
                let (from, to) = if undo { (&mut st.back, &mut st.ahead) } else { (&mut st.ahead, &mut st.back) };
                let (what, d) = from.pop().ok_or(if undo { "Nothing to undo" } else { "Nothing to redo" })?;
                to.push((what.clone(), std::mem::replace(&mut st.doc, d)));
                st.rev += 1;
                st.fx_rev += 1;
                let mut v = self.view(st);
                v["message"] = json!(format!("{}: {what}", if undo { "Undone" } else { "Redone" }));
                return Ok(v);
            }
            "/app/routing/start" => st.running = true,
            "/app/routing/stop" => st.running = false,
            "/app/settings" => {
                merge(&mut st.settings, b.clone());
                return Ok(json!({"settings":st.settings}));
            }
            "/app/midi" => {
                st.midi = b.clone();
                return Ok(json!({"config":st.midi}));
            }
            "/app/mixer/app" | "/app/mixer/device" => {
                for d in st.mixer["devices"].as_array_mut().unwrap().iter_mut().filter(|d| d["id"] == b["device"]) {
                    let hit = if path.ends_with("app") { d["apps"].as_array_mut().unwrap().iter_mut().find(|a| a["key"] == b["key"]) } else { Some(d) };
                    if let Some(x) = hit {
                        for k in ["volume", "muted"] {
                            if !b[k].is_null() { x[k] = b[k].clone() }
                        }
                    }
                }
                return Ok(st.mixer.clone());
            }
            "/app/log/clear" => st.log.clear(),
            "/app/engine/restart" | "/app/open" | "/app/mic" | "/app/plugins/rescan" | "/app/graph/import-matrix" | "/app/midi/test" | "/app/fx/preset/save" | "/app/sets/revert" | "/app/sets/save_default" | "/app/sets/default/clear" | "/app/preview/set" | "/app/preview/clear" | "/app/editor/open" | "/app/editor/import" | "/app/window/show" | "/app/window/hide" | "/app/window/quit" => return Ok(json!({"ok":true})),
            _ => return Err(format!("Nothing answers {path}")),
        }
        Ok(self.view(st))
    }
}

const STRIP: [&str; 6] = ["blue", "mauve", "teal", "peach", "green", "pink"];

fn find_step(list: &[Step], id: &str) -> Option<Vec<usize>> {
    for (i, s) in list.iter().enumerate() {
        if s.id == id && !id.is_empty() {
            return Some(vec![i]);
        }
        if let Some(mut p) = find_step(&s.effects, id) {
            p.insert(0, i);
            return Some(p);
        }
    }
    None
}

impl Backend for Fake {
    fn call(&self, to: To, method: Method, path: &str, body: Option<&Value>) -> Result<Value, String> {
        self.st.lock().unwrap().calls.push((method, path.to_string()));
        let empty = json!({});
        let b = body.unwrap_or(&empty);
        if to == To::Engine {
            if path == START_ENGINE {
                if let Some(e) = &self.stuck {
                    return Err(e.clone());
                }
                self.asleep.store(false, Ordering::Relaxed);
                return Ok(Value::Null);
            }
            if self.asleep.load(Ordering::Relaxed) {
                return Err(OFFLINE.into());
            }
        }
        match (to, method) {
            (To::Devices, m) => self.device_host(m, path, b),
            (_, Method::Get) => self.get(path),
            (_, m) => self.write(m, path, b),
        }
    }

    fn meters(&self, on: &AtomicBool, push: &mut dyn FnMut(MeterFrame)) {
        while on.load(Ordering::Relaxed) {
            push(self.frame_at(self.t0.elapsed().as_secs_f32()));
            std::thread::sleep(Duration::from_millis(33));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(f: &Fake, p: &str, b: Value) -> Value {
        f.call(To::Engine, Method::Post, p, Some(&b)).unwrap_or_else(|e| panic!("{p}: {e}"))
    }

    #[test]
    fn the_set_has_the_shape_we_draw() {
        let f = Fake::new();
        let v: SessionView = serde_json::from_value(f.get("/app/session").unwrap()).unwrap();
        assert_eq!((v.session.tracks.len(), v.session.returns.len()), (7, 6));
        let x: Fx = serde_json::from_value(f.get("/app/fx").unwrap()).unwrap();
        assert_eq!(x.kinds.len(), 26 + etcher_fx::KINDS.len());
        for (sent, real) in x.kinds[26..].iter().zip(etcher_fx::KINDS) {
            let same = sent.params.len() == real.params.len() && sent.params.iter().zip(real.params).all(|(a, b)| a.id == b.id && a.label == b.label && a.help == b.help && a.def == b.def);
            assert!(same, "{} arrives whole", real.name);
        }
        assert!(x.chain("Studio Mic").unwrap().effects.iter().map(Step::count).sum::<usize>() > 45);
        let p: Plugins = serde_json::from_value(f.get("/app/plugins").unwrap()).unwrap();
        assert!(p.live.iter().all(|l| l.cost.is_some()));
    }

    #[test]
    fn changes_undo_and_redo() {
        let f = Fake::new();
        post(&f, "/app/session/set", json!({"strip":"mic","mute":"toggle","sends":{"c-obs":null}}));
        assert!(f.session().tracks[0].mute && !f.session().tracks[0].sends.contains_key("c-obs"));
        post(&f, "/app/undo", json!({}));
        assert!(!f.session().tracks[0].mute && f.session().tracks[0].sends.contains_key("c-obs"));
        post(&f, "/app/redo", json!({}));
        assert!(f.session().tracks[0].mute);
    }

    #[test]
    fn groups_hold_and_release_their_tracks() {
        let f = Fake::new();
        let v = post(&f, "/app/session/group", json!({"strips":["discord","media"]}));
        let g = v["id"].as_str().unwrap().to_string();
        assert_eq!(f.session().order()[2], g);
        post(&f, "/app/session/set", json!({"strip":g,"collapsed":true}));
        assert!(!f.session().order().contains(&"media".to_string()));
        post(&f, "/app/session/ungroup", json!({"group":g}));
        assert!(f.session().groups.is_empty());
    }

    #[test]
    fn a_device_follows_a_rename() {
        let f = Fake::new();
        let c = |b: Value| f.call(To::Devices, Method::Post, "/device", Some(&b)).unwrap();
        c(json!({"id":"track-9","name":"Etcher Guitar","kind":"playback"}));
        let v = c(json!({"id":"track-9","name":"Etcher Bass","kind":"playback"}));
        let names: Vec<_> = v["devices"].as_array().unwrap().iter().filter(|d| d["id"] == "track-9").collect();
        assert_eq!(names.len(), 1);
        assert_eq!(names[0]["name"], "Etcher Bass");
    }
}
