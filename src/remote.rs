//! Talk to the running Etcher app over its local page server. The command
//! line, the assistant tools and a second launch of the app all use this.

use crate::serve::DEFAULT_UI_PORT;
use crate::settings;
use serde_json::Value;
use std::time::Duration;

/// The port the running app wrote down, else the usual one.
pub fn port() -> u16 {
    std::fs::read_to_string(settings::port_path())
        .ok()
        .and_then(|p| p.trim().parse().ok())
        .unwrap_or(DEFAULT_UI_PORT)
}

fn url(path: &str) -> String {
    format!("http://127.0.0.1:{}{path}", port())
}

fn read(r: Result<ureq::Response, ureq::Error>) -> Result<Value, String> {
    match r {
        Ok(resp) => resp
            .into_string()
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
            .map_err(|e| format!("Etcher sent back something unreadable: {e}")),
        Err(ureq::Error::Status(_, resp)) => {
            let text = resp.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["error"].as_str().map(str::to_string))
                .unwrap_or(text);
            Err(msg)
        }
        Err(_) => Err("Etcher is not running. Open it first (Etcher.exe), or run `etcher-cli serve`.".into()),
    }
}

pub fn get(path: &str) -> Result<Value, String> {
    read(ureq::get(&url(path)).set("X-Etcher", "1").timeout(Duration::from_secs(5)).call())
}

pub fn post(path: &str, body: &Value) -> Result<Value, String> {
    read(
        ureq::post(&url(path))
            .set("X-Etcher", "1")
            .set("Content-Type", "application/json")
            .timeout(Duration::from_secs(10))
            .send_string(&body.to_string()),
    )
}
