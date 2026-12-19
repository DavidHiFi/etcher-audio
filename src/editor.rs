//! The sound editor's file side: list, read, save, rename and bin the WAV
//! files in the recordings folder, and run a file through an effects chain
//! offline. The editing itself happens in the page.

use crate::fx::{self, Bank};
use crate::wav;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub enum Reply {
    Json(Value),
    Bytes(&'static str, Vec<u8>),
}

type Out = Result<Reply, (u16, String)>;

fn bad(m: impl Into<String>) -> (u16, String) {
    (400, m.into())
}

pub fn dir() -> PathBuf {
    crate::session::recordings_dir()
}

/// Undo %xx and + in a query value.
pub fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => match std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                Some(v) => {
                    out.push(v);
                    i += 2;
                }
                None => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A plain file name inside the folder: no slashes, no dots at the start,
/// ending in .wav.
fn clean(name: &str) -> Result<String, (u16, String)> {
    let n = name.trim();
    let bad_char = |c: char| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control();
    if n.is_empty() || n.starts_with('.') || n.chars().any(bad_char) || n.len() > 180 {
        return Err(bad(format!("\"{n}\" can't be used as a file name")));
    }
    Ok(if n.to_lowercase().ends_with(".wav") { n.to_string() } else { format!("{n}.wav") })
}

fn file(name: &str) -> Result<PathBuf, (u16, String)> {
    Ok(dir().join(clean(name)?))
}

/// A name that isn't taken yet: "Take.wav", then "Take 2.wav" and so on.
fn free_name(d: &Path, name: &str) -> String {
    if !d.join(name).exists() {
        return name.to_string();
    }
    let stem = name.strip_suffix(".wav").or_else(|| name.strip_suffix(".WAV")).unwrap_or(name);
    (2..).map(|i| format!("{stem} {i}.wav")).find(|n| !d.join(n).exists()).unwrap()
}

fn list() -> Value {
    let d = dir();
    let mut files: Vec<(std::time::SystemTime, Value)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&d) {
        for e in rd.flatten() {
            let p = e.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()).map(str::to_string) else { continue };
            if !p.is_file() || !name.to_lowercase().ends_with(".wav") {
                continue;
            }
            let meta = e.metadata().ok();
            let when = meta.as_ref().and_then(|m| m.modified().ok()).unwrap_or(std::time::UNIX_EPOCH);
            let secs = when.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let v = match wav::info_file(&p) {
                Ok(i) => json!({
                    "name": name, "size": meta.map(|m| m.len()).unwrap_or(0), "modified": secs,
                    "rate": i.rate, "channels": i.channels, "seconds": i.frames as f64 / i.rate as f64, "bits": i.bits, "rf64": i.rf64,
                }),
                Err(e) => json!({ "name": name, "size": meta.map(|m| m.len()).unwrap_or(0), "modified": secs, "error": e }),
            };
            files.push((when, v));
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    json!({ "dir": d.to_string_lossy(), "files": files.into_iter().map(|(_, v)| v).collect::<Vec<_>>() })
}

/// The most sound the editor will hold whole in memory at once. Anything
/// bigger is refused with a 413 the page can show, instead of the editor
/// quietly running out of memory. The HTTP layer has its own cap too.
pub const MAX_WHOLE_BYTES: u64 = 1 << 30;

fn too_big(len: u64) -> (u16, String) {
    let gb = len as f64 / 1_073_741_824.0;
    (413, format!("that sound is {gb:.1} GB — too big for the editor, which holds over 1 GB in memory at once, so nothing was changed"))
}

fn check_size(len: usize) -> Result<(), (u16, String)> {
    if len as u64 > MAX_WHOLE_BYTES {
        Err(too_big(len as u64))
    } else {
        Ok(())
    }
}

/// Trim a processed buffer back to the chosen region: drop `head` frames
/// (warm-up plus the chain's own latency, so a latent effect lands on the
/// frame it belongs on), keep the region, then keep only as much of the
/// silence after it as is still ringing above about -80 dB. A dry chain
/// therefore returns exactly the region, while a reverb tail past the end
/// is kept instead of being cut off.
fn assemble_tail(processed: &[f32], head: usize, region: usize, ch: usize) -> Vec<f32> {
    let frames = processed.len() / ch.max(1);
    let start = head.min(frames);
    let region_end = start.saturating_add(region).min(frames);
    let mut keep_end = region_end;
    for f in region_end..frames {
        if processed[f * ch..(f + 1) * ch].iter().any(|x| x.abs() > 1e-4) {
            keep_end = f + 1;
        }
    }
    processed[start * ch..keep_end * ch].to_vec()
}

/// Every sidechain pick in a chain definition (down into groups), split
/// into before-fader and after-fader sources.
fn sidechain_srcs(effects: &[fx::EffectCfg], pre: &mut Vec<String>, post: &mut Vec<String>) {
    for e in effects {
        if !e.sc_src.is_empty() {
            // Reborrowed so the recursion below can still pass both lists.
            let list = if e.sc_post { &mut *post } else { &mut *pre };
            if !list.iter().any(|s| s == &e.sc_src) {
                list.push(e.sc_src.clone());
            }
        }
        sidechain_srcs(&e.effects, pre, post);
    }
}

/// Whether a chain definition has any step switched on (groups don't count
/// on their own; their children do).
fn any_on(effects: &[fx::EffectCfg]) -> bool {
    effects.iter().any(|e| (e.on && !e.is_group()) || any_on(&e.effects))
}

/// Run interleaved audio through a chain, the way the mixer would, offline.
/// `samples` is `context_frames` of sound before the region (when the page
/// sends it) followed by the region itself; with no context, a second of
/// silence warms the chain up instead, so it doesn't start cold at the
/// region edge. The chain always runs wet (the live bypass is ignored),
/// its reported latency is trimmed off the head, and ringing past the
/// region end is kept (see `assemble_tail`). Returns the processed region.
pub fn render(bank: &Bank, chain: &str, samples: &[f32], rate: u32, ch: usize, context_frames: usize) -> Result<Vec<f32>, String> {
    if rate == 0 || ch == 0 {
        return Err("the sound has no rate or channels".into());
    }
    if samples.len() % ch != 0 {
        return Err("the sound doesn't line up in whole frames".into());
    }
    if samples.iter().any(|x| !x.is_finite()) {
        return Err("the sound has broken samples (not a number), so nothing was changed".into());
    }
    let Some(cfg) = bank.chain(chain) else {
        return Err(format!("no effects chain called \"{chain}\""));
    };
    let (mut sc_pre, mut sc_post) = (Vec::new(), Vec::new());
    sidechain_srcs(&cfg.effects, &mut sc_pre, &mut sc_post);
    if !sc_pre.is_empty() || !sc_post.is_empty() {
        let mut names = sc_pre.clone();
        names.extend(sc_post.iter().cloned());
        crate::applog::warn("editor", format!("rendering \"{chain}\" offline: its sidechain ({}) hears silence, so ducking will differ from live", names.join(", ")));
    }
    let total = samples.len() / ch;
    let context_frames = context_frames.min(total);
    let region = total - context_frames;
    if region == 0 {
        return Ok(Vec::new());
    }
    fx::flush_denormals();
    let mut c = fx::Chain::new(chain, rate, ch);
    if !c.wait_ready(bank, std::time::Duration::from_secs(60)) {
        return Err(format!("the effects in \"{chain}\" took over a minute to load, so nothing was changed"));
    }
    if !c.found() {
        return Err(format!("no effects chain called \"{chain}\""));
    }
    let warmup = if context_frames == 0 { rate as usize } else { 0 };
    // Silence after the region: enough for the chain's latency plus a 2 s
    // tail, so trimming the latency off the head can't eat the region end.
    let tail = c.latency_samples() as usize + 2 * rate as usize;
    let mut buf: Vec<f32> = Vec::with_capacity((warmup + total + tail) * ch);
    buf.resize(warmup * ch, 0.0);
    buf.extend_from_slice(samples);
    buf.resize(buf.len() + tail * ch, 0.0);
    // No sidechain sound offline: feed every pick silence (an empty pick
    // would read as "listen to yourself" and duck on the sound itself).
    let block = 512 * ch;
    for part in buf.chunks_mut(block) {
        let silent = |srcs: &[String]| -> std::collections::HashMap<String, Vec<f32>> {
            srcs.iter().map(|s| (s.clone(), vec![0.0; part.len()])).collect()
        };
        c.sync(bank);
        c.arm_sidechains(&silent(&sc_pre), &silent(&sc_post));
        c.run(part, false);
    }
    if buf.iter().any(|x| !x.is_finite()) {
        return Err("the effects produced broken sound (not a number), so nothing was changed".into());
    }
    let head = warmup + context_frames + c.latency_samples() as usize;
    let out = assemble_tail(&buf, head, region, ch);
    // Not-broken, but not silent about it either: a render that comes back
    // bit-for-bit the dry region while steps are switched on means flat
    // settings, and is exactly what a plug-in that failed to load (it
    // passes sound through untouched) looks like from outside the chain.
    let dry = &samples[context_frames * ch..];
    if any_on(&cfg.effects) && dry.iter().any(|x| *x != 0.0) && out[..dry.len().min(out.len())] == dry[..out.len().min(dry.len())] && out.len() >= dry.len() {
        crate::applog::warn("editor", format!("rendering \"{chain}\" changed nothing — every step may be off or flat, or a plug-in failed to load"));
    }
    Ok(out)
}

pub fn route(bank: &Bank, method: &str, path: &str, query: &std::collections::HashMap<String, String>, body: &[u8]) -> Out {
    let q = |k: &str| query.get(k).map(|v| unescape(v)).unwrap_or_default();
    let js = || -> Result<Value, (u16, String)> {
        if body.is_empty() {
            Ok(json!({}))
        } else {
            serde_json::from_slice(body).map_err(|e| bad(format!("bad request body: {e}")))
        }
    };
    match (method, path) {
        ("GET", "/app/editor/files") => Ok(Reply::Json(list())),
        ("GET", "/app/editor/audio") => {
            let p = file(&q("name"))?;
            let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            if len > MAX_WHOLE_BYTES {
                return Err(too_big(len));
            }
            let b = std::fs::read(&p).map_err(|e| (404, format!("can't read {}: {e}", p.display())))?;
            Ok(Reply::Bytes("audio/wav", b))
        }
        ("POST", "/app/editor/save") => {
            check_size(body.len())?;
            let info = wav::info(body).map_err(bad)?;
            let d = dir();
            std::fs::create_dir_all(&d).map_err(|e| (409, e.to_string()))?;
            let want = clean(&q("name"))?;
            let name = if q("overwrite") == "1" { want } else { free_name(&d, &want) };
            let p = d.join(&name);
            let tmp = p.with_extension("wav.part");
            std::fs::write(&tmp, body).map_err(|e| (409, format!("can't write {}: {e}", tmp.display())))?;
            std::fs::rename(&tmp, &p).map_err(|e| (409, format!("can't save {}: {e}", p.display())))?;
            crate::applog::info("editor", format!("saved {name} ({:.1} s)", info.frames as f64 / info.rate as f64));
            Ok(Reply::Json(json!({ "name": name, "files": list()["files"] })))
        }
        // A sound file from anywhere, copied into the recordings folder as a WAV.
        // The editor's Windows file picker hands over the path.
        ("POST", "/app/editor/import") => {
            let b = js()?;
            let src = PathBuf::from(b["path"].as_str().unwrap_or("").trim());
            let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if !crate::clips::EXTS.contains(&ext.as_str()) {
                return Err(bad("pick a sound file: WAV, MP3, FLAC, OGG, M4A or AIFF"));
            }
            let len = std::fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
            if len > MAX_WHOLE_BYTES {
                return Err(too_big(len));
            }
            let raw = std::fs::read(&src).map_err(|e| (404, format!("can't read {}: {e}", src.display())))?;
            let body = if wav::info(&raw).is_ok() {
                raw
            } else {
                let a = crate::clips::decode_file(&src).map_err(bad)?;
                wav::encode(&a.data, a.rate, 2, wav::Format::Float32)
            };
            let info = wav::info(&body).map_err(bad)?;
            if info.frames == 0 {
                return Err(bad("the file is empty"));
            }
            let d = dir();
            std::fs::create_dir_all(&d).map_err(|e| (409, e.to_string()))?;
            let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let name = free_name(&d, &clean(&stem)?);
            let p = d.join(&name);
            let tmp = p.with_extension("wav.part");
            std::fs::write(&tmp, &body).map_err(|e| (409, format!("can't write {}: {e}", tmp.display())))?;
            std::fs::rename(&tmp, &p).map_err(|e| (409, format!("can't save {}: {e}", p.display())))?;
            crate::applog::info("editor", format!("imported {name} ({:.1} s)", info.frames as f64 / info.rate as f64));
            Ok(Reply::Json(json!({ "name": name, "files": list()["files"] })))
        }
        ("POST", "/app/editor/render") => {
            check_size(body.len())?;
            let chain = q("chain");
            // Frames of real sound before the region, when the page sends
            // any (it must send those frames at the head of the body too).
            let context: usize = q("context").parse().unwrap_or(0);
            let (info, s) = wav::decode(body).map_err(bad)?;
            let out = render(bank, &chain, &s, info.rate, info.channels as usize, context).map_err(bad)?;
            Ok(Reply::Bytes("audio/wav", wav::encode(&out, info.rate, info.channels, wav::Format::Float32)))
        }
        // The same sound at another sample rate (for sharing), converted
        // offline with a windowed sinc rather than the live linear path.
        ("POST", "/app/editor/resample") => {
            check_size(body.len())?;
            let rate: u32 = q("rate").parse().map_err(|_| bad("pick a sample rate, like 44100"))?;
            if !(8_000..=384_000).contains(&rate) {
                return Err(bad("that sample rate is out of range (8000 to 384000)"));
            }
            let (info, s) = wav::decode(body).map_err(bad)?;
            let out = wav::resample(&s, info.rate, rate, info.channels).map_err(bad)?;
            let fmt = match (info.float, info.bits) {
                (false, 16) => wav::Format::Pcm16,
                (false, 24) => wav::Format::Pcm24,
                _ => wav::Format::Float32,
            };
            Ok(Reply::Bytes("audio/wav", wav::encode(&out, rate, info.channels, fmt)))
        }
        ("POST", "/app/editor/rename") => {
            let b = js()?;
            let from = file(b["name"].as_str().unwrap_or(""))?;
            let to_name = clean(b["to"].as_str().unwrap_or(""))?;
            let to = dir().join(&to_name);
            if !from.exists() {
                return Err((404, "that file isn't there any more".into()));
            }
            if to.exists() && !to.eq(&from) {
                return Err((409, format!("there is already a file called {to_name}")));
            }
            std::fs::rename(&from, &to).map_err(|e| (409, e.to_string()))?;
            Ok(Reply::Json(json!({ "name": to_name, "files": list()["files"] })))
        }
        ("POST", "/app/editor/delete") => {
            let b = js()?;
            let name = clean(b["name"].as_str().unwrap_or(""))?;
            let from = dir().join(&name);
            let bin = dir().join("Deleted");
            std::fs::create_dir_all(&bin).map_err(|e| (409, e.to_string()))?;
            let to = bin.join(free_name(&bin, &name));
            std::fs::rename(&from, &to).map_err(|e| (409, e.to_string()))?;
            crate::applog::info("editor", format!("moved {name} to the Deleted folder"));
            Ok(Reply::Json(json!({ "files": list()["files"] })))
        }
        ("POST", "/app/editor/open") => {
            let b = js()?;
            let d = dir();
            let _ = std::fs::create_dir_all(&d);
            let mut cmd = std::process::Command::new("explorer.exe");
            match b["name"].as_str().filter(|n| !n.is_empty()) {
                Some(n) => cmd.arg(format!("/select,{}", file(n)?.display())),
                None => cmd.arg(&d),
            };
            cmd.spawn().map_err(|e| (409, e.to_string()))?;
            Ok(Reply::Json(json!({ "ok": true })))
        }
        _ => Err((404, format!("no such page: {path}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_queries() {
        assert_eq!(unescape("My%20Take+1.wav"), "My Take 1.wav");
        assert_eq!(unescape("100%"), "100%");
        assert_eq!(unescape("%E2%9C%93"), "\u{2713}");
    }

    #[test]
    fn refuses_paths() {
        assert!(clean("..\\x").is_err());
        assert!(clean("a/b").is_err());
        assert!(clean(".hidden").is_err());
        assert_eq!(clean("Take 1").unwrap(), "Take 1.wav");
        assert_eq!(clean("Take.WAV").unwrap(), "Take.WAV");
    }

    #[test]
    fn renders_through_a_chain() {
        let bank = Bank::new(fx::seed(), None);
        let name = bank.snapshot().chains.first().map(|c| c.name.clone()).unwrap();
        let s: Vec<f32> = (0..4800).map(|i| ((i as f32) * 0.03).sin() * 0.3).collect();
        let out = render(&bank, &name, &s, 48_000, 2, 0).unwrap();
        assert!(out.iter().all(|x| x.is_finite()));
        assert!(out.len() >= s.len(), "the region is never shortened");
        assert!(render(&bank, "nope", &s, 48_000, 2, 0).is_err());
    }

    #[test]
    fn assemble_trims_the_head_and_keeps_only_a_loud_tail() {
        // Mono, 100 frames processed: 10 frames of head to drop, a
        // 20-frame region, then a tail that rings at frame 32 only.
        let mut p = vec![0f32; 100];
        p[10 + 5] = 1.0; // a click 5 frames into the region
        p[10 + 20 + 2] = 0.4; // ringing 2 frames past the region end
        p[10 + 20 + 9] = 0.00005; // below hearing, must not extend the tail
        let out = assemble_tail(&p, 10, 20, 1);
        assert_eq!(out.len(), 23);
        assert_eq!(out.iter().position(|x| *x == 1.0), Some(5), "latency trim puts the click back on its frame");
        assert_eq!(out[22], 0.4);
        // Nothing ringing past the end means exactly the region comes back.
        let mut p = vec![0f32; 100];
        p[15] = 1.0;
        let out = assemble_tail(&p, 10, 20, 1);
        assert_eq!(out.len(), 20);
        assert_eq!(out.iter().position(|x| *x == 1.0), Some(5));
    }

    #[test]
    fn oversize_sound_is_refused_out_loud() {
        assert!(check_size(1024).is_ok());
        let e = check_size((MAX_WHOLE_BYTES + 1) as usize).unwrap_err();
        assert_eq!(e.0, 413);
        assert!(e.1.contains("too big"), "{}", e.1);
    }

    #[test]
    fn resample_route_changes_the_rate() {
        let bank = Bank::new(fx::seed(), None);
        let s: Vec<f32> = (0..9600).map(|i| ((i as f32) * 0.03).sin() * 0.3).collect();
        let body = wav::encode(&s, 48_000, 2, wav::Format::Float32);
        let mut query = std::collections::HashMap::new();
        query.insert("rate".to_string(), "44100".to_string());
        let r = route(&bank, "POST", "/app/editor/resample", &query, &body).unwrap();
        let Reply::Bytes(_, b) = r else { panic!("expected sound bytes") };
        let i = wav::info(&b).unwrap();
        assert_eq!((i.rate, i.frames), (44_100, 4410));
    }
}
