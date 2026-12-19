//! Tools for AI assistants over standard input (the MCP protocol), so an
//! assistant can drive the running Etcher app: presets, effects, routes.

use crate::remote;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

pub fn serve() {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let method = msg["method"].as_str().unwrap_or_default().to_string();
        if method.starts_with("notifications/") {
            continue;
        }
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        let result = match method.as_str() {
            "initialize" => Ok(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "etcher", "version": env!("CARGO_PKG_VERSION") }
            })),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => Ok(call_tool(&msg)),
            "ping" => Ok(json!({})),
            other => Err(format!("{other} is not supported")),
        };
        let resp = match result {
            Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
            Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": e } }),
        };
        let _ = writeln!(out, "{resp}");
        let _ = out.flush();
    }
}

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": props, "required": required }
    })
}

fn tools() -> Vec<Value> {
    vec![
        tool("etcher_status", "Whether routing is on, how many routes are playing, the current preset, and whether effects are bypassed or the voice is muted.", json!({}), &[]),
        tool("etcher_routes", "Every route: where the sound comes from, where it goes, its volume, its effects chain and whether it is playing.", json!({}), &[]),
        tool("etcher_route", "Switch one route on or off, by its name (its label, or \"source to destination\").", json!({
            "route": { "type": "string" },
            "on": { "type": "boolean", "description": "Leave out to flip it" }
        }), &["route"]),
        tool("etcher_effects", "Every effects chain with each effect, whether it is on, and its settings; plus the list of effects Etcher has with each setting's range.", json!({}), &[]),
        tool("etcher_effect", "Turn one effect on or off, or change its settings. Effects are numbered from 1 in their chain.", json!({
            "chain": { "type": "string", "description": "Chain name, for example Voice or Fun rack" },
            "number": { "type": "integer", "minimum": 1 },
            "on": { "type": "boolean" },
            "settings": { "type": "object", "description": "Setting name to number, for example {\"semitones\": -5}" }
        }), &["chain", "number"]),
        tool("etcher_preset", "Switch to preset A to E: its effects and which routes are on.", json!({
            "key": { "type": "string", "enum": ["A", "B", "C", "D", "E"] }
        }), &["key"]),
        tool("etcher_bypass", "Pass every effects chain through untouched, or bring effects back.", json!({ "on": { "type": "boolean" } }), &["on"]),
        tool("etcher_mute", "Silence every route that has an effects chain (the mic), or unmute.", json!({ "on": { "type": "boolean" } }), &["on"]),
    ]
}

fn call_tool(msg: &Value) -> Value {
    let name = msg.pointer("/params/name").and_then(Value::as_str).unwrap_or_default();
    let a = msg.pointer("/params/arguments").cloned().unwrap_or_else(|| json!({}));
    let r = match name {
        "etcher_status" => remote::get("/app/state"),
        "etcher_routes" => remote::get("/app/routes"),
        "etcher_route" => remote::post("/app/routes/enable", &json!({ "route": a["route"], "on": a["on"] })),
        "etcher_effects" => remote::get("/app/fx").map(|mut v| {
            if let Some(o) = v.as_object_mut() {
                o.remove("live");
            }
            v
        }),
        "etcher_effect" => {
            let mut b = json!({ "chain": a["chain"], "number": a["number"] });
            if a["on"].is_boolean() {
                b["on"] = a["on"].clone();
            }
            if a["settings"].is_object() {
                b["params"] = a["settings"].clone();
            }
            remote::post("/app/fx/effect", &b).map(|_| json!("done"))
        }
        "etcher_preset" => remote::post("/app/fx/preset/apply", &json!({ "key": a["key"] })).map(|v| v["message"].clone()),
        "etcher_bypass" => remote::post("/app/fx/bypass", &json!({ "on": a["on"] })).map(|v| json!({ "bypass": v["bypass"] })),
        "etcher_mute" => remote::post("/app/fx/mute", &json!({ "on": a["on"] })).map(|v| json!({ "muted": v["muted"] })),
        other => Err(format!("no tool called {other}")),
    };
    match r {
        Ok(v) => json!({ "content": [{ "type": "text", "text": if let Value::String(s) = &v { s.clone() } else { v.to_string() } }] }),
        Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    }
}
