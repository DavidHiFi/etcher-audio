//! etcher-cli: the command line for Etcher Audio Router. Runs routes on its own,
//! or drives the running app: presets, effects, bypass, mute and routes.

use etcher::fx::{self, catalogue, Bank};
use etcher::{matrixmap, mcp, moveover, remote, serve, session, settings, wasapi};
use serde_json::{json, Value};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut ui_port = serve::DEFAULT_UI_PORT;
    let mut pos: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--ui-port" {
            i += 1;
            ui_port = args.get(i).and_then(|v| v.parse().ok()).unwrap_or(ui_port);
        } else {
            pos.push(args[i].clone());
        }
        i += 1;
    }
    let cmd = pos.first().map(String::as_str).unwrap_or("help");
    let rest = pos.get(1..).unwrap_or(&[]);
    let code = match cmd {
        "devices" => cmd_devices(),
        "tone" => cmd_tone(rest),
        "pair" => cmd_pair(rest),
        "name-endpoints" => cmd_name_endpoints(),
        "run" => cmd_run(rest),
        "moveover" => cmd_moveover(rest),
        "effects" => cmd_effects(rest),
        "serve" => match serve::serve(ui_port) {
            Ok(()) => 0,
            Err(e) => fail(e),
        },
        "mcp" => {
            mcp::serve();
            0
        }
        "status" => remote::get("/app/state").map(|v| print_status(&v)).unwrap_or_else(fail),
        "preset" => cmd_preset(rest),
        "bypass" => flag("/app/fx/bypass", rest, "bypass"),
        "mute" => flag("/app/fx/mute", rest, "mute"),
        "fx" => cmd_fx(rest),
        "route" => cmd_route(rest),
        "vst" => etcher::vst3::cli::run(rest),
        "start" => remote::post("/app/routing/start", &json!({})).map(|_| say("Routing on")).unwrap_or_else(fail),
        "stop" => remote::post("/app/routing/stop", &json!({})).map(|_| say("Routing off")).unwrap_or_else(fail),
        _ => {
            help();
            0
        }
    };
    ExitCode::from(code as u8)
}

fn fail(e: String) -> i32 {
    println!("{e}");
    2
}

fn say(s: &str) -> i32 {
    println!("{s}");
    0
}

fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

fn print_status(v: &Value) -> i32 {
    let (f, r) = (&v["fx"], &v["routing"]);
    println!(
        "Routing {}, {} of {} routes playing",
        on_off(r["running"].as_bool().unwrap_or(false)),
        r["live"].as_u64().unwrap_or(0),
        r["routes"].as_u64().unwrap_or(0)
    );
    println!(
        "Preset {}  Effects {}  Voice {}",
        f["active"].as_str().unwrap_or("-"),
        if f["bypass"].as_bool().unwrap_or(false) { "bypassed" } else { "on" },
        if f["muted"].as_bool().unwrap_or(false) { "muted" } else { "live" },
    );
    0
}

fn cmd_devices() -> i32 {
    match wasapi::endpoints() {
        Ok(eps) => {
            for e in &eps {
                let kind = if e.flow == wasapi::Flow::Render { "Speaker" } else { "Mic" };
                println!("{kind:<8}{:<9}{}", if e.is_default { "default" } else { "" }, e.name);
            }
            0
        }
        Err(e) => fail(format!("Could not list sound devices: {e}")),
    }
}

/// Rename the Etcher endpoints Windows calls "Speakers". Run as admin; the
/// installer calls it. Exits 1 if any rename failed or none were found.
fn cmd_name_endpoints() -> i32 {
    let owned = etcher::vdev::Store::load(&etcher::vdev::store_path());
    match wasapi::name_etcher_endpoints(&|id| owned.owns_endpoint(id)) {
        Ok(list) => {
            for (name, what) in &list {
                println!("{name}: {what}");
            }
            let bad = list.is_empty() || list.iter().any(|(_, w)| w.starts_with("rename failed"));
            println!("{} Etcher endpoints checked", list.len());
            if bad { 1 } else { 0 }
        }
        Err(e) => fail(format!("Could not name the Etcher endpoints: {e}")),
    }
}

fn cmd_tone(args: &[String]) -> i32 {
    let mut device = String::new();
    let mut seconds: u64 = 3;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--device" => {
                i += 1;
                device = args.get(i).cloned().unwrap_or_default();
            }
            "--seconds" => {
                i += 1;
                seconds = args.get(i).and_then(|v| v.parse().ok()).unwrap_or(3);
            }
            other => return fail(format!("tone does not know {other}")),
        }
        i += 1;
    }
    // Plays pure silence while listening to its own output: proves both sides
    // of the sound path work without making a sound.
    match wasapi::self_test(seconds, &device) {
        Ok((dev, frames)) => say(&format!("Silent test on {dev}: heard {frames} frames back, nothing audible")),
        Err(e) => fail(format!("Silent test failed: {e}")),
    }
}

/// Play a 1 kHz tone into one device and listen on another (or its own
/// loopback): `pair --play "Etcher Feed 1" --record "Etcher Virtual Input 1"`.
/// Exits 1 unless the tone comes back.
fn cmd_pair(args: &[String]) -> i32 {
    let (mut play, mut record, mut seconds) = (String::new(), String::new(), 3u64);
    let mut i = 0;
    while i < args.len() {
        let v = args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--play" => play = v,
            "--record" => record = v,
            "--seconds" => seconds = v.parse().unwrap_or(3),
            other => return fail(format!("pair does not know {other}")),
        }
        i += 2;
    }
    if play.is_empty() {
        return fail("pair needs --play <speaker name>".into());
    }
    match wasapi::pair_test(&play, &record, seconds) {
        Ok(r) => {
            let ok = r.rms_db > -30.0 && (r.freq_hz - 1000.0).abs() < 50.0;
            println!("Played 1000 Hz into {}; heard on {}: {} frames, {:.1} dB, about {:.0} Hz. {}", r.play, r.heard, r.frames, r.rms_db, r.freq_hz, if ok { "PASS" } else { "FAIL" });
            if ok { 0 } else { 1 }
        }
        Err(e) => fail(format!("Pair test failed: {e}")),
    }
}

/// Run the mixer session here in the terminal, without the app. An old route
/// table (--routes) is turned into a session the first time.
fn cmd_run(args: &[String]) -> i32 {
    let mut routes = settings::routes_path().to_string_lossy().into_owned();
    let mut path = session::path();
    let mut fx_path = settings::effects_path();
    let mut seconds: u64 = 0;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--session" => {
                i += 1;
                path = args.get(i).map(Into::into).unwrap_or(path);
            }
            "--config" | "--routes" => {
                i += 1;
                routes = args.get(i).cloned().unwrap_or(routes);
            }
            "--effects" => {
                i += 1;
                fx_path = args.get(i).map(Into::into).unwrap_or(fx_path);
            }
            "--seconds" => {
                i += 1;
                seconds = args.get(i).and_then(|v| v.parse().ok()).unwrap_or(0);
            }
            other => return fail(format!("run does not know {other}")),
        }
        i += 1;
    }
    let s = match session::load_or_migrate(&path, &routes) {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let bank = match Bank::load(fx_path) {
        Ok(b) => b,
        Err(e) => return fail(e),
    };
    match session::run_cli(s, &bank, seconds) {
        Ok(()) => 0,
        Err(e) => fail(e),
    }
}

/// Move a set off VB-Matrix. `plan` only reads; `apply` writes a new file and leaves the old one.
fn cmd_moveover(args: &[String]) -> i32 {
    let usage = "usage: etcher-cli moveover plan --session FILE [--map FILE], apply --session FILE --out FILE [--map FILE], or undo";
    let verb = args.first().map(String::as_str).unwrap_or("");
    if verb == "undo" {
        return say("Nothing to undo: the old set file was never changed. Open it again.");
    }
    let (mut from, mut out, mut map) = (None, None, None);
    for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
        let slot = match pair[0].as_str() {
            "--session" => &mut from,
            "--out" => &mut out,
            "--map" => &mut map,
            other => return fail(format!("moveover does not know {other}")),
        };
        *slot = pair.get(1).cloned();
    }
    let (Some(from), true) = (from, verb == "plan" || (verb == "apply" && out.is_some())) else { return fail(usage.into()) };
    let read = |p: &str| std::fs::read_to_string(p).map_err(|e| format!("cannot read {p}: {e}"));
    let planned = read(&from).and_then(|raw| {
        let set: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| format!("{from} is not a set file: {e}"))?;
        let map = match &map {
            Some(p) => moveover::Map::read(&read(p)?)?,
            None => moveover::Map::default(),
        };
        let seen = seen_devices();
        let ends: Vec<_> = seen.iter().map(|d| matrixmap::Endpoint { name: &d.name, render: d.render }).collect();
        let paths = moveover::matrix_driver(&set).and_then(|d| matrixmap::current(&d, &ends));
        Ok((moveover::plan(&set, &map, paths.as_ref())?, seen))
    });
    let (plan, seen) = match planned {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    if let Some(out) = out.filter(|_| verb == "apply") {
        return match moveover::apply(&plan).and_then(|set| moveover::write_new(out.as_ref(), &set)) {
            Ok(()) => {
                for d in &plan.devices {
                    println!("Needs a {} device \"{}\" (id {})", d.kind, d.name, d.id);
                }
                say(&format!("Wrote {out}. {from} is unchanged, so there is nothing to undo."))
            }
            Err(e) => fail(e),
        };
    }
    // Names and Windows' own defaults only. This never asks the device host, and never changes a Windows setting.
    let picks = moveover::picks(&plan, &seen, &[]);
    print!("{}", moveover::words(&plan, &picks));
    let all = json!({ "changes": plan.changes, "devices": plan.devices, "windows": picks });
    say(&format!("\n{}", serde_json::to_string_pretty(&all).unwrap_or_default()))
}

fn seen_devices() -> Vec<moveover::Seen> {
    let found = wasapi::endpoints().unwrap_or_default();
    found.into_iter().map(|e| moveover::Seen { render: e.flow == wasapi::Flow::Render, default: e.is_default, id: e.id, name: e.name }).collect()
}

/// List every effect Etcher has and its settings, or one in detail.
fn cmd_effects(args: &[String]) -> i32 {
    match args.first() {
        None => {
            for g in ["Voice", "Fun", "Tools"] {
                println!("{g}");
                for k in catalogue::KINDS.iter().filter(|k| k.group == g) {
                    println!("  {:<14}{:<18}{}", k.id, k.name, k.about);
                }
            }
            say("\n`etcher-cli effects <name>` lists one effect's settings.")
        }
        Some(id) => {
            let Some(k) = catalogue::find(id) else { return fail(format!("No effect called \"{id}\". `etcher-cli effects` lists them.")) };
            println!("{}: {}", k.name, k.about);
            for p in k.params {
                let range = match p.kind {
                    "switch" => "on or off".to_string(),
                    "pick" => p.choices.iter().enumerate().map(|(i, c)| format!("{i} {c}")).collect::<Vec<_>>().join(", "),
                    _ => format!("{} to {} {}", p.min, p.max, p.unit),
                };
                println!("  {:<14}{:<22}{}", p.id, range.trim(), p.help);
            }
            0
        }
    }
}

fn cmd_preset(args: &[String]) -> i32 {
    let Some(key) = args.first() else {
        return match remote::get("/app/fx") {
            Ok(v) => {
                let active = v["active"].as_str().unwrap_or("");
                for p in v["presets"].as_array().into_iter().flatten() {
                    let k = p["key"].as_str().unwrap_or("");
                    println!("{} {k}  {:<12}{}", if k == active { ">" } else { " " }, p["name"].as_str().unwrap_or(""), p["about"].as_str().unwrap_or(""));
                }
                0
            }
            Err(e) => fail(e),
        };
    };
    if args.get(1).map(String::as_str) == Some("save") {
        return remote::post("/app/fx/preset/save", &json!({ "key": key, "routes": true }))
            .map(|_| say(&format!("Saved the current effects and routes into preset {}", key.to_uppercase())))
            .unwrap_or_else(fail);
    }
    match remote::post("/app/fx/preset/apply", &json!({ "key": key })) {
        Ok(v) => say(v["message"].as_str().unwrap_or("Done")),
        Err(e) => fail(e),
    }
}

fn flag(path: &str, args: &[String], what: &str) -> i32 {
    let body = match args.first().map(String::as_str) {
        Some("on") => json!({ "on": true }),
        Some("off") => json!({ "on": false }),
        None | Some("toggle") => json!({}),
        Some(o) => return fail(format!("{what} takes on, off or nothing (to flip it), not {o}")),
    };
    match remote::post(path, &body) {
        Ok(v) => {
            let on = v[if what == "bypass" { "bypass" } else { "muted" }].as_bool().unwrap_or(false);
            say(match (what, on) {
                ("bypass", true) => "Every effect bypassed",
                ("bypass", false) => "Effects back on",
                (_, true) => "Voice muted",
                (_, false) => "Voice live",
            })
        }
        Err(e) => fail(e),
    }
}

/// `fx` lists chains; `fx <chain>` lists its effects; `fx <chain> <n> on|off|toggle`
/// or `fx <chain> <n> <setting> <value>` changes one.
fn cmd_fx(args: &[String]) -> i32 {
    let view = match remote::get("/app/fx") {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let file: fx::FxFile = match serde_json::from_value(json!({ "chains": view["chains"], "presets": view["presets"], "active": view["active"] })) {
        Ok(f) => f,
        Err(e) => return fail(e.to_string()),
    };
    let Some(name) = args.first() else {
        for c in &file.chains {
            let on = c.effects.iter().filter(|e| e.on).count();
            println!("{:<14}{on} of {} effects on  {}", c.name, c.effects.len(), c.about);
        }
        return 0;
    };
    let Some(chain) = file.chain(name) else { return fail(format!("No chain called \"{name}\"")) };
    let Some(n) = args.get(1) else {
        for (i, e) in chain.effects.iter().enumerate() {
            let k = catalogue::find(&e.kind);
            let label = if e.label.is_empty() { k.map(|k| k.name).unwrap_or(&e.kind).to_string() } else { e.label.clone() };
            println!("{:>2} {:<4}{label}", i + 1, on_off(e.on));
        }
        return 0;
    };
    let Ok(number) = n.parse::<usize>() else { return fail("Effects are numbered from 1; `etcher-cli fx <chain>` lists them.".into()) };
    let body = match (args.get(2).map(String::as_str), args.get(3)) {
        (Some("on"), None) => json!({ "chain": chain.name, "number": number, "on": true }),
        (Some("off"), None) => json!({ "chain": chain.name, "number": number, "on": false }),
        (Some("toggle"), None) => json!({ "chain": chain.name, "number": number, "on": "toggle" }),
        (Some(id), Some(v)) => {
            let Ok(v) = v.parse::<f32>() else { return fail(format!("{id} needs a number")) };
            json!({ "chain": chain.name, "number": number, "params": { id: v } })
        }
        _ => return fail("usage: etcher-cli fx <chain> <number> on|off|toggle, or <setting> <value>".into()),
    };
    match remote::post("/app/fx/effect", &body) {
        Ok(_) => say("Done"),
        Err(e) => fail(e),
    }
}

fn cmd_route(args: &[String]) -> i32 {
    let Some(name) = args.first() else {
        return match remote::get("/app/routes") {
            Ok(v) => {
                for r in v["routes"].as_array().into_iter().flatten() {
                    let label = r["label"].as_str().filter(|l| !l.is_empty()).map(str::to_string).unwrap_or_else(|| {
                        format!("{} to {}", r["source"].as_str().unwrap_or(""), r["to"].as_str().unwrap_or(""))
                    });
                    let fx = r["effects"].as_str().filter(|e| !e.is_empty()).map(|e| format!("  effects: {e}")).unwrap_or_default();
                    println!("{:<4}{label}{fx}", on_off(r["enabled"].as_bool().unwrap_or(false)));
                }
                0
            }
            Err(e) => fail(e),
        };
    };
    let on = match args.get(1).map(String::as_str) {
        Some("on") => json!(true),
        Some("off") => json!(false),
        None | Some("toggle") => Value::Null,
        Some(o) => return fail(format!("route takes on, off or toggle, not {o}")),
    };
    match remote::post("/app/routes/enable", &json!({ "route": name, "on": on })) {
        Ok(_) => say("Done"),
        Err(e) => fail(e),
    }
}

fn help() {
    println!(
        "etcher-cli - the command line for Etcher Audio Router

Works on its own
  devices                     every speaker and mic on this PC
  effects [name]              every effect Etcher has, or one effect's settings
  run [--session FILE] [--effects FILE] [--seconds N]
                              play the mixer here in the terminal (0 = until Ctrl+C)
  moveover plan --session FILE [--map FILE]
                              what moving a set off VB-Matrix would change
  moveover apply --session FILE --out FILE [--map FILE]
                              write the moved set to a new file
  tone [--device NAME] [--seconds N]
                              silent test of the sound path
  pair --play NAME [--record NAME] [--seconds N]
                              1 kHz tone into one device, checked on another
                              (or its own loopback when --record is left out)
  serve                       the Etcher page in a browser
  vst scan [--full]           find installed plugin effects, VST3 and old VST2
                              (each one opened safely)
  vst list                    the plugins found last time
  vst probe2 FILE.dll         what one old VST2 plugin is (used by the scanner)
  vst import-als FILE [--rack NAME] [--save CHAIN]
                              read an Ableton set's plugins and racks
  vst selftest [FILE.als] [--vst2]
                              load, play, save and reopen real plugins
                              (--vst2: only the old-plugin pass)
  mcp                         tools for AI assistants (over standard input)

Drives the running app
  status                      routing, preset, bypass and mute in two lines
  start | stop                turn routing on or off
  preset [A-E]                list presets, or switch to one
  preset <A-E> save           save the current effects and routes into one
  bypass [on|off]             pass every chain through untouched
  mute [on|off]               silence every route that has effects (your mic)
  fx [chain] [n on|off|toggle] [n <setting> <value>]
                              list chains and effects, or change one
  route [name] [on|off|toggle]
                              list tracks, or switch one on or off

Files live in {}",
        settings::dir().display()
    );
}
