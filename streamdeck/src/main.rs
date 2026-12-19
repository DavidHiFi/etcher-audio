#![windows_subsystem = "windows"]
//! Etcher for Stream Deck. Stream Deck starts this program with the socket
//! port and a few names; it then draws the keys and runs the presses.

mod actions;
mod core;
mod gfx;
mod model;
mod net;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let (Some(port), Some(uuid), Some(register)) = (arg("-port").and_then(|p| p.parse::<u16>().ok()), arg("-pluginUUID"), arg("-registerEvent")) else {
        return;
    };
    match net::ws_connect(port) {
        Ok((w, r)) => core::run(w, r, uuid, register),
        Err(_) => std::process::exit(1),
    }
}
