//! etcher-devices: the small admin helper behind Etcher's per-track Windows
//! devices. One job per run: arguments in, a JSON result file out. Etcher
//! starts it with the runas verb, hidden. It only ever touches endpoints of
//! the "Etcher Virtual Audio" device and refuses everything else.
//!
//!   etcher-devices list   --out result.json
//!   etcher-devices show   --id <endpoint id> --out result.json
//!   etcher-devices hide   --id <endpoint id> --out result.json
//!   etcher-devices rename --id <endpoint id> --name <text> --out result.json
//!   etcher-devices batch  --job steps.json --out result.json

#![windows_subsystem = "windows"]

use etcher::vdev::{self, Step};
use serde_json::{json, Value};

fn arg(args: &[String], key: &str) -> Option<String> {
    args.iter().position(|a| a == key).and_then(|i| args.get(i + 1)).cloned()
}

fn run(args: &[String]) -> Result<Value, String> {
    let action = args.first().map(String::as_str).unwrap_or("");
    let steps: Vec<Step> = match action {
        "list" => {
            let eps = vdev::list()?;
            return Ok(json!({ "ok": true, "driver": !eps.is_empty(), "endpoints": eps }));
        }
        "show" => vec![Step::Show { id: arg(args, "--id").ok_or("--id is needed")? }],
        "hide" => vec![Step::Hide { id: arg(args, "--id").ok_or("--id is needed")? }],
        "rename" => vec![Step::Rename { id: arg(args, "--id").ok_or("--id is needed")?, name: arg(args, "--name").ok_or("--name is needed")? }],
        "batch" => {
            let job = arg(args, "--job").ok_or("--job is needed")?;
            let text = std::fs::read_to_string(&job).map_err(|e| format!("job: {e}"))?;
            serde_json::from_str(&text).map_err(|e| format!("job: {e}"))?
        }
        other => return Err(format!("unknown action {other:?}")),
    };
    // Stop at the first step that fails, and say which one.
    let mut done = Vec::new();
    for (i, s) in steps.iter().enumerate() {
        match vdev::exec_step(s) {
            Ok(()) => done.push(json!({ "step": i, "op": s, "ok": true })),
            Err(e) => {
                done.push(json!({ "step": i, "op": s, "ok": false, "error": e }));
                return Ok(json!({ "ok": false, "error": format!("step {} failed: {e}", i + 1), "steps": done }));
            }
        }
    }
    let eps = vdev::list().unwrap_or_default();
    Ok(json!({ "ok": true, "steps": done, "endpoints": eps }))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = arg(&args, "--out");
    let result = run(&args).unwrap_or_else(|e| json!({ "ok": false, "error": e }));
    let ok = result["ok"] == json!(true);
    if let Some(p) = out {
        let _ = std::fs::write(p, serde_json::to_string_pretty(&result).unwrap_or_default());
    }
    std::process::exit(if ok { 0 } else { 1 });
}
