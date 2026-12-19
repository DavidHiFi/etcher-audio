//! Finding the installed VST3 effects. Each plugin file is opened in its own
//! short-lived `etcher-cli vst scan-one` process, so one that crashes or hangs
//! while starting cannot take Etcher down. Results are kept in plugins.json and
//! files that have not changed are not opened again.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::module::{self, ClassInfo};

/// One effect you can put in a chain.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PluginInfo {
    pub uid: String,
    pub name: String,
    pub vendor: String,
    /// Steinberg's sub categories, e.g. "Fx|EQ".
    pub category: String,
    #[serde(default)]
    pub version: String,
    /// The .vst3 file or bundle folder.
    pub path: String,
    /// A synth or sampler: it plays notes instead of changing sound. Only
    /// listed when true, so effects look the same as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub instrument: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct FileEntry {
    pub path: String,
    pub modified: u64,
    #[serde(default)]
    pub classes: Vec<ClassInfo>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// "moduleinfo" when read from the bundle's description, "factory" when opened.
    #[serde(default)]
    pub source: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Cache {
    /// Unix time of the last scan.
    pub scanned: u64,
    pub files: Vec<FileEntry>,
}

impl Cache {
    /// Every effect and instrument class (helper classes left out), by name.
    /// Instruments carry `instrument: true`.
    pub fn plugins(&self) -> Vec<PluginInfo> {
        let mut out: Vec<PluginInfo> = self
            .files
            .iter()
            .flat_map(|f| {
                f.classes.iter().filter(|c| is_plugin(c)).map(|c| PluginInfo {
                    uid: c.uid.clone(),
                    name: c.name.clone(),
                    vendor: c.vendor.clone(),
                    category: c.sub.clone(),
                    version: c.version.clone(),
                    path: f.path.clone(),
                    instrument: is_instrument(c),
                })
            })
            .collect();
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.uid.cmp(&b.uid)));
        // One entry per plugin id, whichever name it sorted under: the
        // same class can be reported by two files (or twice by one), and
        // adjacent-only dedup kept both when their names differed.
        let mut seen = std::collections::HashSet::new();
        out.retain(|p| seen.insert(p.uid.to_ascii_lowercase()));
        out
    }

    pub fn failed(&self) -> Vec<(String, String)> {
        self.files.iter().filter(|f| !f.error.is_empty()).map(|f| (f.path.clone(), f.error.clone())).collect()
    }

    pub fn find(&self, uid: &str) -> Option<PluginInfo> {
        self.plugins().into_iter().find(|p| p.uid.eq_ignore_ascii_case(uid))
    }
}

/// A class that makes or changes sound (not a controller or helper class).
pub fn is_plugin(c: &ClassInfo) -> bool {
    c.category == "Audio Module Class"
}

/// A synth or sampler, by its sub categories ("Instrument|Synth").
pub fn is_instrument(c: &ClassInfo) -> bool {
    is_plugin(c) && c.sub.split('|').any(|s| s.eq_ignore_ascii_case("Instrument"))
}

pub fn is_effect(c: &ClassInfo) -> bool {
    is_plugin(c) && !is_instrument(c)
}

pub fn cache_path() -> PathBuf {
    if let Ok(p) = std::env::var("ETCHER_PLUGINS") {
        return PathBuf::from(p);
    }
    crate::settings::dir().join("plugins.json")
}

pub fn load_cache() -> Cache {
    std::fs::read_to_string(cache_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save_cache(c: &Cache) -> Result<(), String> {
    let p = cache_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(c).map_err(|e| e.to_string())? + "\n").map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("cannot replace {}: {e}", p.display()))
}

/// The standard places Windows keeps VST3 plugins (the all-users one and the per-user one).
pub fn system_roots() -> Vec<PathBuf> {
    let mut v = Vec::new();
    let common = std::env::var("CommonProgramFiles").unwrap_or_else(|_| r"C:\Program Files\Common Files".into());
    v.push(PathBuf::from(common).join("VST3"));
    if let Ok(l) = std::env::var("LOCALAPPDATA") {
        v.push(PathBuf::from(l).join("Programs").join("Common").join("VST3"));
    }
    v
}

/// The folders to scan now: the standard ones and the custom one, as the
/// settings say. With the settings at their defaults this is the same list as before.
pub fn roots() -> Vec<PathBuf> {
    crate::settings::load().vst3_folders(system_roots())
}

/// Every .vst3 file or bundle under `root`.
pub fn find_plugins(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let is_vst3 = p.extension().is_some_and(|x| x.eq_ignore_ascii_case("vst3"));
            if is_vst3 {
                out.push(p);
            } else if p.is_dir() && depth < 6 {
                stack.push((p, depth + 1));
            }
        }
    }
    out.sort();
    out
}

fn modified(p: &Path) -> u64 {
    let bin = module::binary_of(p).unwrap_or_else(|| p.to_path_buf());
    std::fs::metadata(&bin).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)
}

/// Read a bundle's moduleinfo.json (JSON with trailing commas) if it has one.
pub fn moduleinfo(p: &Path) -> Option<Vec<ClassInfo>> {
    let raw = std::fs::read_to_string(p.join("Contents").join("Resources").join("moduleinfo.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&strip_trailing_commas(&raw)).ok()?;
    let fvendor = v["Factory Info"]["Vendor"].as_str().unwrap_or("").to_string();
    let classes = v["Classes"].as_array()?;
    let out: Vec<ClassInfo> = classes
        .iter()
        .filter_map(|c| {
            let uid = super::uid_words(c["CID"].as_str()?).map(|w| format!("{:08X}{:08X}{:08X}{:08X}", w[0], w[1], w[2], w[3]))?;
            let vendor = c["Vendor"].as_str().filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| fvendor.clone());
            let sub = c["Sub Categories"].as_array().map(|a| a.iter().filter_map(|s| s.as_str()).collect::<Vec<_>>().join("|")).unwrap_or_default();
            Some(ClassInfo {
                uid,
                name: c["Name"].as_str()?.to_string(),
                vendor,
                category: c["Category"].as_str().unwrap_or("").to_string(),
                sub,
                version: c["Version"].as_str().unwrap_or("").to_string(),
            })
        })
        .collect();
    (!out.is_empty()).then_some(out)
}

fn strip_trailing_commas(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_str = false;
    let mut esc = false;
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        if c == '"' {
            in_str = true;
        }
        if c == ',' {
            let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
            if matches!(next, Some('}') | Some(']')) {
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Open one plugin in this process and list its classes. Used by the
/// `scan-one` child; call it in-process only for plugins already trusted.
pub fn scan_one_here(p: &Path) -> Result<Vec<ClassInfo>, String> {
    let path = p.to_path_buf();
    super::on_ui(move || module::load(&path).map(|m| m.classes()))
}

/// Load the first sound-making class in this process, run silent sound
/// through it, read its settings, and open and close its window hidden.
/// Used by the `probe-one` child on full scans, so a plugin that only
/// crashes once it is actually started is found by the scan instead of by
/// the owner's first session. Call in-process only in that child.
pub fn probe_one_here(p: &Path) -> Result<serde_json::Value, String> {
    let path = p.to_path_buf();
    super::on_ui_timeout(60, move || probe_inner(&path)).ok_or_else(|| "did not answer within 60 s".to_string())?
}

fn probe_inner(path: &Path) -> Result<serde_json::Value, String> {
    use super::plugin::{Instance, Runner};
    use std::sync::Arc;
    let classes = module::load(path)?.classes();
    let Some(c) = classes.iter().find(|c| is_plugin(c)) else { return Err("no sound-making class in this file".into()) };
    let inst = Arc::new(Instance::load(path, &c.uid, 48_000.0)?);
    inst.start_processing()?;
    let mut r = Runner::new(Arc::clone(&inst));
    let mut buf = vec![0.0f32; 480 * 2];
    r.process(&mut buf, 2);
    let failed = r.failed;
    let (state, ctrl) = inst.state()?;
    drop(r);
    let mut editor = String::new();
    if inst.has_editor() {
        let i2 = Arc::clone(&inst);
        match super::editor::open(i2, "Etcher plugin check", false, Box::new(|_| {})) {
            Ok(hwnd) => {
                super::editor::close(hwnd);
                editor = "opened and closed".into();
            }
            Err(e) => editor = format!("window failed: {e}"),
        }
    }
    Ok(serde_json::json!({
        "name": inst.name,
        "uid": c.uid,
        "state_bytes": state.len(),
        "ctrl_bytes": ctrl.len(),
        "failed": failed,
        "editor": editor,
    }))
}

/// Probe one plugin in a hidden child process (`probe-one`).
pub fn probe_one_child(p: &Path, timeout: Duration) -> Result<serde_json::Value, String> {
    child_json("probe-one", p, timeout)
}

/// The program to run `vst scan-one` with: etcher-cli itself, or the one next
/// to the tray app.
fn scanner() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    if me.file_stem().is_some_and(|s| s.eq_ignore_ascii_case("etcher-cli")) {
        return Some(me);
    }
    let side = me.with_file_name("etcher-cli.exe");
    side.is_file().then_some(side)
}

pub const SCAN_TIMEOUT: Duration = Duration::from_secs(45);

/// Open one plugin in a hidden child process, giving up after `timeout`.
pub fn scan_one_child(p: &Path, timeout: Duration) -> Result<Vec<ClassInfo>, String> {
    let v = child_json("scan-one", p, timeout)?;
    serde_json::from_value(v["classes"].clone()).map_err(|e| e.to_string())
}

/// Run `etcher-cli vst <sub> <file>` hidden and return the last JSON line it
/// printed. An `error` field in it, a crash or a timeout is an `Err`.
///
/// The child's stdout is a temp file, not a pipe: a plugin that spawns a
/// grandchild inheriting the pipe would hold it open after the child exits
/// or is killed, and a reader thread waiting for EOF would hang past the
/// timeout forever. A file has no EOF to wait for; it is read once the
/// child is done (or killed) and removed.
pub(crate) fn child_json(sub: &str, p: &Path, timeout: Duration) -> Result<serde_json::Value, String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let Some(exe) = scanner() else {
        return Err("etcher-cli.exe is not installed next to Etcher, so plugins cannot be checked safely".into());
    };
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let out_path = std::env::temp_dir().join(format!("etcher-vst-{}-{sub}-{stamp}-{seq}.jsonl", std::process::id()));
    let out_file = std::fs::File::create(&out_path).map_err(|e| format!("cannot start the plugin checker: {e}"))?;
    let spawned = Command::new(exe)
        .args(["vst", sub])
        .arg(p)
        .creation_flags(0x0800_0000) // no console window
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_file))
        .stderr(Stdio::null())
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&out_path);
            return Err(format!("cannot start the plugin checker: {e}"));
        }
    };
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break None,
        }
    };
    let text = std::fs::read_to_string(&out_path).unwrap_or_default();
    let _ = std::fs::remove_file(&out_path);
    let Some(status) = status else {
        return Err(format!("did not answer within {} s", timeout.as_secs()));
    };
    let v: serde_json::Value = text.lines().rev().find_map(|l| serde_json::from_str(l).ok()).ok_or_else(|| {
        if status.success() {
            "gave no answer".to_string()
        } else {
            format!("crashed while loading (exit code {:#x})", status.code().unwrap_or(-1) as u32)
        }
    })?;
    if let Some(e) = v["error"].as_str() {
        return Err(e.to_string());
    }
    Ok(v)
}

static SCANNING: AtomicBool = AtomicBool::new(false);
static LAST_ERROR: Mutex<String> = Mutex::new(String::new());

pub fn scanning() -> bool {
    SCANNING.load(Ordering::Relaxed)
}

pub fn last_error() -> String {
    LAST_ERROR.lock().unwrap().clone()
}

/// Scan every plugin folder. `full` opens every file again; otherwise files
/// that have not changed keep their last result. `say` gets progress lines.
pub fn scan(full: bool, say: &(dyn Fn(&str) + Sync)) -> Result<Cache, String> {
    if SCANNING.swap(true, Ordering::AcqRel) {
        return Err("a plugin scan is already running".into());
    }
    let r = scan_inner(full, say);
    *LAST_ERROR.lock().unwrap() = r.as_ref().err().cloned().unwrap_or_default();
    SCANNING.store(false, Ordering::Release);
    r
}

fn scan_inner(full: bool, say: &(dyn Fn(&str) + Sync)) -> Result<Cache, String> {
    let old = load_cache();
    let mut files: Vec<PathBuf> = roots().iter().flat_map(|r| find_plugins(r)).collect();
    // A custom folder that sits inside a standard one must not list a plugin twice.
    let mut seen = std::collections::HashSet::new();
    files.retain(|p| seen.insert(p.to_string_lossy().to_lowercase()));
    let next = Mutex::new(0usize);
    let results: Mutex<Vec<FileEntry>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| loop {
                let i = {
                    let mut g = next.lock().unwrap();
                    let i = *g;
                    *g += 1;
                    i
                };
                let Some(p) = files.get(i) else { break };
                let path = p.to_string_lossy().to_string();
                let m = modified(p);
                if !full {
                    if let Some(e) = old.files.iter().find(|e| e.path == path && e.modified == m && e.error.is_empty()) {
                        results.lock().unwrap().push(e.clone());
                        continue;
                    }
                }
                let entry = match moduleinfo(p) {
                    Some(classes) => FileEntry { path: path.clone(), modified: m, classes, error: String::new(), source: "moduleinfo".into() },
                    None => match scan_one_child(p, SCAN_TIMEOUT) {
                        Ok(classes) => {
                            // A full scan also starts each plugin in a
                            // throwaway child (silent sound, settings read,
                            // window opened hidden), so one that only dies
                            // once started is reported here, not mid-session.
                            let error = if full {
                                match probe_one_child(p, SCAN_TIMEOUT) {
                                    Ok(_) => String::new(),
                                    Err(e) => format!("started but failed its check: {e}"),
                                }
                            } else {
                                String::new()
                            };
                            FileEntry { path: path.clone(), modified: m, classes, error, source: "factory".into() }
                        }
                        Err(error) => FileEntry { path: path.clone(), modified: m, classes: Vec::new(), error, source: "factory".into() },
                    },
                };
                say(&match entry.error.is_empty() {
                    true => format!("{}: {} class(es)", path, entry.classes.len()),
                    false => format!("{}: {}", path, entry.error),
                });
                results.lock().unwrap().push(entry);
            });
        }
    });
    let mut files = results.into_inner().unwrap();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let cache = Cache { scanned: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0), files };
    save_cache(&cache)?;
    Ok(cache)
}

/// Find where a plugin lives: the cache first, then a quick scan if needed.
pub fn locate(uid: &str) -> Result<PluginInfo, String> {
    if let Some(p) = load_cache().find(uid) {
        if Path::new(&p.path).exists() {
            return Ok(p);
        }
    }
    let c = scan(false, &|_| {})?;
    c.find(uid).ok_or_else(|| format!("plugin {uid} is not installed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_commas_are_dropped_outside_strings() {
        let s = strip_trailing_commas("{\"a\": [1, 2,], \"b,\": \"x,]\", }");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["a"][1], 2);
        assert_eq!(v["b,"], "x,]");
    }

    fn class(uid: &str, sub: &str) -> ClassInfo {
        ClassInfo { uid: uid.into(), name: uid.into(), vendor: String::new(), category: "Audio Module Class".into(), sub: sub.into(), version: String::new() }
    }

    #[test]
    fn instruments_are_listed_and_marked() {
        let cache = Cache {
            scanned: 1,
            files: vec![FileEntry {
                path: "x.vst3".into(),
                classes: vec![class("A", "Fx|EQ"), class("B", "Instrument|Synth"), class("C", "instrument")],
                ..Default::default()
            }],
        };
        let all = cache.plugins();
        assert_eq!(all.iter().map(|p| (p.uid.as_str(), p.instrument)).collect::<Vec<_>>(), vec![("A", false), ("B", true), ("C", true)]);
        assert!(cache.find("b").is_some_and(|p| p.instrument));
        // An effect's JSON has no instrument field, so old pages see no change.
        assert!(serde_json::to_value(&all[0]).unwrap().get("instrument").is_none());
        assert_eq!(serde_json::to_value(&all[1]).unwrap()["instrument"], true);
        assert!(is_effect(&class("A", "Fx")) && !is_effect(&class("B", "Instrument")));
    }

    #[test]
    fn one_plugin_id_appears_once_whatever_its_names() {
        fn named(uid: &str, name: &str) -> ClassInfo {
            ClassInfo { uid: uid.into(), name: name.into(), vendor: String::new(), category: "Audio Module Class".into(), sub: "Fx".into(), version: String::new() }
        }
        let cache = Cache {
            scanned: 1,
            files: vec![
                FileEntry { path: "a.vst3".into(), classes: vec![named("SAME", "Zebra EQ"), named("OTHER", "Mono")], ..Default::default() },
                FileEntry { path: "b.vst3".into(), classes: vec![named("same", "Alpha EQ")], ..Default::default() },
            ],
        };
        let all = cache.plugins();
        // Sorted by name the duplicate lands first ("Alpha EQ"); the id
        // still appears exactly once.
        assert_eq!(all.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["Alpha EQ", "Mono"]);
    }
}
