//! Pictures of the interface on whatever a running engine holds: `live <folder> [engine address]`.
//! It only ever reads, nothing appears on the desktop, and the engine's sound is left alone.
use etcher_ui::{app::App, client::{Client, Http}, gpu::{Gpu, Stage}, kit, overlay::Dialog};
use std::{path::PathBuf, sync::Arc, time::{Duration, Instant}};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(a.get(1).expect("a folder"));
    let engine = a.get(2).map_or("127.0.0.1:8768", String::as_str);
    std::fs::create_dir_all(&dir).unwrap();
    let client = Client::threaded(Arc::new(Http::new(engine, "127.0.0.1:8771", true)), Arc::new(|| {}));
    let mut app = App::new(client, None);
    app.saved.welcomed = true;
    app.saved.start_engine = false;
    app.saved.own_devices = false;
    let mut s = Stage::new(app, 1440.0, 900.0);
    let mut gpu = Gpu::new([1440, 900]);
    let run = |s: &mut Stage, secs: f32| {
        let (t, mut worst) = (Instant::now(), 0.0f32);
        while t.elapsed().as_secs_f32() < secs {
            let f = Instant::now();
            s.skip(1.0 / 30.0);
            worst = worst.max(f.elapsed().as_secs_f32() * 1e3);
            std::thread::sleep(Duration::from_millis(33));
        }
        worst
    };
    run(&mut s, 5.0);
    println!("loaded: {}, offline: {}, {} tracks, {} returns, {} chains", s.app.loaded, s.app.offline, s.app.ses.tracks.len(), s.app.ses.returns.len(), s.app.fx.chains.len());
    let mut shot = |s: &mut Stage, name: &str, w: u32, h: u32| {
        s.size = eframe::egui::vec2(w as f32, h as f32);
        gpu.resize([w, h]);
        let worst = run(s, 1.5);
        kit::watch_cuts();
        let t = Instant::now();
        let out = s.step(1.0 / 30.0);
        let ms = t.elapsed().as_secs_f32() * 1e3;
        let mut cuts = kit::take_cuts();
        cuts.sort();
        cuts.dedup();
        gpu.render(&s.ctx, out);
        gpu.save(&dir.join(format!("{name}.png"))).unwrap();
        println!("{name}: {ms:.2} ms, slowest {worst:.2} ms, cut: {cuts:?}");
    };
    for view in ["session", "arrange", "clips", "patch"] {
        s.app.saved.view = view.into();
        shot(&mut s, view, 1440, 900);
    }
    s.app.saved.view = "session".into();
    shot(&mut s, "wide", 2560, 1400);
    shot(&mut s, "narrow", 760, 520);
    for page in ["sound", "plugins"] {
        s.app.dialog = Some(Dialog::settings(page));
        shot(&mut s, &format!("settings-{page}"), 1440, 900);
    }
    s.app.dialog = Some(Dialog::Health);
    shot(&mut s, "health", 1440, 900);
}
