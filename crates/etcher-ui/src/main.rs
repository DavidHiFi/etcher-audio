#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! The Etcher window. `--demo` opens it on a made-up set, with no sound engine.
//! `--quiet` opens it without taking the keyboard from the program in front.

use eframe::egui;
use etcher_ui::{app::{App, Win}, client::{Client, Http}};
use std::{path::PathBuf, sync::Arc, time::Duration};

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    let value = |a: &str, or: &str| args.iter().position(|x| x == a).and_then(|i| args.get(i + 1)).cloned().unwrap_or(or.into());
    let demo = has("--demo");
    let dir = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Etcher").join(if demo { "window-demo" } else { "window" });
    let _ = std::fs::create_dir_all(&dir);
    // One window at a time: a second start brings the first one forward.
    let call = dir.join("show");
    let lock = std::fs::File::create(dir.join("lock"));
    if let Ok(l) = &lock {
        if matches!(l.try_lock(), Err(std::fs::TryLockError::WouldBlock)) {
            if !has("--quiet") {
                let _ = std::fs::write(&call, "");
            }
            return Ok(());
        }
    }
    let _ = std::fs::remove_file(&call);
    let engine = value("--engine", "http://127.0.0.1:8768");
    let devices = value("--devices", "http://127.0.0.1:8771");
    let look_only = has("--read-only");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("Etcher").with_icon(etcher_ui::app::icon()).with_app_id("Etcher").with_inner_size([1440.0, 900.0]).with_min_inner_size([760.0, 520.0]).with_active(!has("--quiet")),
        persist_window: true,
        persistence_path: Some(dir.join("place.ron")),
        ..Default::default()
    };
    eframe::run_native(
        "Etcher",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_millis(500));
                if std::fs::remove_file(&call).is_ok() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    ctx.request_repaint();
                }
            });
            let app = if demo {
                App::demo().0
            } else {
                let ctx = cc.egui_ctx.clone();
                App::new(Client::threaded(Arc::new(Http::new(&engine, &devices, look_only)), Arc::new(move || ctx.request_repaint())), Some(dir.join("window.json")))
            };
            app.prepare(&cc.egui_ctx);
            let _keep = Box::leak(Box::new(lock));
            Ok(Box::new(Win::new(app)))
        }),
    )
}
