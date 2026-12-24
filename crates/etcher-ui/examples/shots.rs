//! Pictures of the real interface on the stand-in set: `shots <folder> [name part]`.
//! Prints any words that had to be cut short, and how long a frame takes.
use eframe::egui::{pos2, Key, Modifiers};
use etcher_ui::{app::App, gpu::{Gpu, Stage}, kit, overlay::Dialog};
use std::{path::PathBuf, time::Instant};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(a.get(1).expect("a folder"));
    let only = a.get(2).cloned().unwrap_or_default();
    std::fs::create_dir_all(&dir).unwrap();
    let mut gpu = Gpu::new([1440, 900]);
    let mut shot = |name: &str, w: u32, h: u32, ppp: f32, set: &dyn Fn(&mut Stage)| {
        if !name.contains(&only) {
            return;
        }
        let (app, fake) = App::demo();
        let mut s = Stage::new(app, w as f32 / ppp, h as f32 / ppp);
        s.ppp = ppp;
        s.app.saved.welcomed = true;
        gpu.resize([w, h]);
        let warm = |s: &mut Stage, n: usize| {
            for _ in 0..n {
                s.app.feed(fake.frame_at(s.t as f32));
                s.skip(1.0 / 30.0);
            }
        };
        warm(&mut s, 12);
        set(&mut s);
        warm(&mut s, 24);
        kit::watch_cuts();
        s.skip(1.0 / 60.0);
        let t = Instant::now();
        let out = s.step(1.0 / 60.0);
        let cpu = t.elapsed().as_secs_f32() * 1e3;
        let mut cuts = kit::take_cuts();
        cuts.sort();
        cuts.dedup();
        gpu.render(&s.ctx, out);
        gpu.save(&dir.join(format!("{name}.png"))).unwrap();
        println!("{name}: {cpu:.2} ms, next {:.2}s, cut: {cuts:?}", s.next);
    };
    let page = |p: &'static str| move |s: &mut Stage| s.app.dialog = Some(Dialog::settings(p));
    let open = |f: fn() -> Dialog| move |s: &mut Stage| s.app.dialog = Some(f());
    let view = |v: &'static str| move |s: &mut Stage| s.app.saved.view = v.into();
    shot("session", 1440, 900, 1.0, &|_| {});
    shot("session-wide", 2560, 1400, 1.0, &|_| {});
    shot("session-narrow", 760, 520, 1.0, &|_| {});
    shot("session-narrow-empty", 760, 520, 1.0, &|s| {
        let id = s.app.ses.returns.iter().find(|r| r.effects.is_empty()).map(|r| r.id.clone()).unwrap();
        s.app.pick(&id, false, false);
    });
    shot("session-150", 1920, 1080, 1.5, &|_| {});
    shot("session-tall-rack", 1440, 900, 1.0, &|s| s.app.saved.devices_h = 420.0);
    for (name, view, hold) in [("measure", 0.0, 0.0), ("measure-bars", 1.0, 1.0), ("measure-history", 2.0, 1.0)] {
        shot(name, 1600, 900, 1.0, &|s| {
            // An empty return, so both devices are in view.
            let id = s.app.ses.returns.iter().find(|r| r.effects.is_empty()).map_or("obs".into(), |r| r.id.clone());
            s.app.pick(&id, false, false);
            for (kind, on) in [("spectrum", [("view", f32::min(view, 1.0)), ("hold", hold)]), ("tuner", [("view", view), ("names", hold)])] {
                let params = on.iter().map(|(k, v)| (k.to_string(), *v)).collect();
                s.app.add_step(&id, etcher_ui::model::Step { kind: kind.into(), on: true, params, ..Default::default() }, None);
            }
        });
    }
    for (name, kinds) in [("moves", ["lfo", "auto-pan", "envelope-follower"]), ("moves-shaper", ["shaper", "auto-pan", "filter-delay"])] {
        shot(name, 1600, 900, 1.0, &|s| {
            let id = s.app.ses.returns.iter().find(|r| r.effects.is_empty()).map_or("obs".into(), |r| r.id.clone());
            s.app.pick(&id, false, false);
            let kind = s.app.fx.kinds.iter().find(|k| k.id == "auto-pan").cloned().unwrap_or_default();
            let maps: Vec<_> = kind.params.iter().filter(|p| p.kind == "number").take(3)
                .map(|p| etcher_ui::model::MacroMap { step: "target".into(), param: p.id.clone(), min: p.min, max: p.max }).collect();
            for k in kinds {
                let own = if k == "auto-pan" { "target" } else { "" };
                let maps = if k == kinds[0] { maps.clone() } else { vec![] };
                s.app.add_step(&id, etcher_ui::model::Step { kind: k.into(), on: true, id: own.into(), maps, ..Default::default() }, None);
            }
        });
    }
    for kind in ["filter-delay", "resonators", "roar", "multiband-dynamics", "hybrid-reverb", "voice-cleaner"] {
        shot(&format!("sets-{kind}"), 1600, 900, 1.0, &|s| {
            let id = s.app.ses.returns.iter().find(|r| r.effects.is_empty()).map_or("obs".into(), |r| r.id.clone());
            s.app.pick(&id, false, false);
            s.app.add_step(&id, etcher_ui::model::Step { kind: kind.into(), on: true, ..Default::default() }, None);
        });
    }
    for (name, w, h, ppp) in [("eq-eight", 1440, 900, 1.0), ("eq-eight-short", 1000, 620, 1.0), ("eq-eight-150", 1440, 900, 1.5)] {
        shot(name, w, h, ppp, &|s| {
            let id = s.app.ses.returns.iter().find(|r| r.effects.is_empty()).map_or("obs".into(), |r| r.id.clone());
            s.app.pick(&id, false, false);
            let params = [("b1on", 1.0), ("b1type", 1.0), ("b1freq", 80.0), ("b2on", 1.0), ("b2freq", 320.0), ("b2gain", -6.5), ("b2q", 1.2), ("b3on", 1.0), ("b3freq", 3400.0), ("b3gain", 5.0), ("b4on", 1.0), ("b4type", 5.0), ("b4freq", 11000.0), ("b4gain", 3.0)];
            let params = params.map(|(k, v)| (k.to_string(), v)).into_iter().collect();
            s.app.add_step(&id, etcher_ui::model::Step { kind: "eq8".into(), on: true, params, ..Default::default() }, None);
        });
    }
    for (name, w, h) in [("eq-hundred", 1440, 900), ("eq-hundred-short", 1000, 620), ("eq-hundred-list", 1440, 900)] {
        shot(name, w, h, 1.0, &|s| {
            let id = s.app.ses.returns.iter().find(|r| r.effects.is_empty()).map_or("obs".into(), |r| r.id.clone());
            s.app.pick(&id, false, false);
            let mut params = std::collections::BTreeMap::new();
            for n in 1..=36 {
                let t = n as f32 / 37.0;
                let bell = 8.0 * (t * 9.0).sin() * (0.4 + 0.6 * (t * 31.0).cos().abs());
                for (what, v) in [("on", 1.0), ("freq", 25.0 * 700f32.powf(t)), ("gain", bell), ("q", 5.0)] {
                    params.insert(format!("b{n}{what}"), v);
                }
            }
            s.app.add_step(&id, etcher_ui::model::Step { kind: "eq-hundred".into(), on: true, params, ..Default::default() }, None);
            if name.ends_with("list") {
                s.settle();
                let key = etcher_ui::app::App::fold_key(&s.app.step.clone().unwrap());
                if let Some(r) = s.ctx.read_response(etcher_ui::app::nid("eq", &key).with("choose")) {
                    s.click(r.rect.center());
                }
            }
        });
    }
    shot("session-clip", 1440, 900, 1.0, &|s| {
        s.app.slot = Some(("board".into(), 0));
        s.app.saved.clip = true;
    });
    shot("session-light", 1440, 900, 1.0, &|s| s.app.change("mode", serde_json::json!("light")));
    // A made-up theme in Ableton's file layout.
    let ask = std::env::temp_dir().join("etcher-shot.ask");
    let line = |tag: &str, c: &str| format!("<{tag} Value=\"#{c}\" />");
    let body: String = [("ControlForeground", "e8e0d4"), ("TextDisabled", "8f8474"), ("SurfaceBackground", "2b2622"), ("ChosenDefault", "ff9d5c"), ("SelectionBackground", "ffd27a"), ("ChosenAlternative", "ffc421"), ("ChosenPlay", "7ed492"), ("ChosenRecord", "ff5a4d")].iter().map(|x| line(x.0, x.1)).collect();
    std::fs::write(&ask, format!("<Ableton><Theme>{body}</Theme></Ableton>")).unwrap();
    shot("session-ableton-theme", 1440, 900, 1.0, &|s| s.app.wear(&ask.to_string_lossy()));
    shot("arrange", 1440, 900, 1.0, &view("arrange"));
    shot("patch", 1440, 900, 1.0, &view("patch"));
    shot("browser-sounds", 1440, 900, 1.0, &|s| s.app.saved.browser_tab = "sounds".into());
    shot("browser-programs", 1440, 900, 1.0, &|s| s.app.saved.browser_tab = "programs".into());
    for p in ["look", "sound", "plugins", "start", "limits", "keys", "about"] {
        shot(&format!("settings-{p}"), 1440, 900, 1.0, &page(p));
    }
    shot("settings-narrow", 760, 520, 1.0, &page("look"));
    shot("settings-devices-off", 1440, 900, 1.0, &|s| {
        page("sound")(s);
        s.app.host_ok = false;
    });
    shot("settings-devices-failed", 760, 520, 1.0, &|s| {
        page("sound")(s);
        s.app.host = std::rc::Rc::new(etcher_ui::model::HostState {
            driver: "missing".into(),
            error: Some("Windows did not accept the add-on. Restart Windows, then try again.".into()),
            ..Default::default()
        });
    });
    let silent = |why: Option<&'static str>| move |s: &mut Stage| {
        s.app = App::demo_on(etcher_ui::fake::Fake::asleep(Some(why.unwrap_or("Not yet")))).0;
        s.app.starting = why.is_none();
    };
    shot("engine-starting", 1440, 900, 1.0, &silent(None));
    shot("engine-stuck", 760, 520, 1.0, &silent(Some("The sound engine started, then stopped straight away")));
    shot("tool-apps", 1440, 900, 1.0, &open(|| Dialog::Apps { find: String::new() }));
    shot("tool-health", 1440, 900, 1.0, &open(|| Dialog::Health));
    shot("tool-log", 1440, 900, 1.0, &open(|| Dialog::Log { find: String::new(), bad: false }));
    shot("tool-midi", 1440, 900, 1.0, &open(|| Dialog::Midi));
    shot("tool-welcome", 1440, 900, 1.0, &open(|| Dialog::Welcome));
    shot("tool-commands", 1440, 900, 1.0, &|s| s.key(Key::K, Modifiers::COMMAND | Modifiers::CTRL));
    shot("menu", 1440, 900, 1.0, &|s| s.right_click(pos2(420.0, 70.0)));
}
