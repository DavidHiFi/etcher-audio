//! Finding installed VST2 effects. A .dll is only believed after it has been
//! opened in its own short-lived `etcher-cli vst probe2` process, so a plugin
//! that crashes or hangs while starting cannot take Etcher down. Results are
//! kept in a file next to plugins.json and unchanged files are not opened again.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::host::{fnv1a, Facts, Instance, Runner};
use super::{parse_uid, uid_string};

/// What a probe learned about one .dll.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct FileEntry {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub modified: u64,
    /// File length and a cheap hash of its first/last 64 KiB: with the
    /// (whole-second) modification time this is the reuse key, so a plugin
    /// replaced within the same second is still re-probed. Zero in entries
    /// saved before these existed, which simply re-probe once.
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub hash: u64,
    /// The plugin number, decimal. Empty when the file is not a usable plugin.
    #[serde(default)]
    pub uid: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub inputs: i32,
    #[serde(default)]
    pub outputs: i32,
    #[serde(default)]
    pub params: i32,
    #[serde(default)]
    pub chunks: bool,
    #[serde(default)]
    pub editor: bool,
    /// A synth or sampler (it makes sound from notes). Only listed when true,
    /// so effects look the same as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub instrument: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Cache {
    pub scanned: u64,
    pub files: Vec<FileEntry>,
}

impl Cache {
    /// Plugins you can put in a chain: effects, and instruments (marked
    /// `instrument`) for a MIDI track.
    pub fn plugins(&self) -> Vec<FileEntry> {
        let mut v: Vec<FileEntry> = self.files.iter().filter(|f| f.error.is_empty() && !f.uid.is_empty()).cloned().collect();
        v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        v
    }

    /// Files that are not plugins or did not start. Libraries that simply have
    /// no plugin entry point, and 32-bit plugins (which a 64-bit app cannot
    /// load at all), are left out: both are normal in shared plugin folders.
    pub fn failed(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .filter(|f| !f.error.is_empty() && !f.error.contains("no VSTPluginMain") && !f.error.contains("32-bit"))
            .map(|f| (f.path.clone(), f.error.clone()))
            .collect()
    }

    pub fn find_path(&self, path: &str) -> Option<&FileEntry> {
        self.files.iter().find(|f| f.error.is_empty() && !f.uid.is_empty() && f.path.eq_ignore_ascii_case(path))
    }

    pub fn find_uid(&self, uid: i32) -> Option<&FileEntry> {
        let want = uid_string(uid);
        self.files.iter().find(|f| f.error.is_empty() && f.uid == want && Path::new(&f.path).exists())
    }
}

/// The cache sits beside plugins.json (or the file ETCHER_PLUGINS names).
pub fn cache_path() -> PathBuf {
    let base = crate::vst3::scan::cache_path();
    let stem = base.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "plugins".into());
    base.with_file_name(format!("{stem}-vst2.json"))
}

pub fn load_cache() -> Cache {
    std::fs::read_to_string(cache_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Serializes every cache write (full scans and locate updates race each
/// other otherwise, and two writers to one temp name could lose both).
static CACHE_LOCK: Mutex<()> = Mutex::new(());
static CACHE_SEQ: AtomicU64 = AtomicU64::new(0);

fn save_cache(c: &Cache) -> Result<(), String> {
    let _g = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    write_cache_locked(c)
}

/// Write the cache. Caller holds `CACHE_LOCK`. The temp name is unique per
/// writer, so a rename never collides with another writer's file.
fn write_cache_locked(c: &Cache) -> Result<(), String> {
    let p = cache_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let n = CACHE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = PathBuf::from(format!("{}.tmp{}-{}", p.display(), std::process::id(), n));
    std::fs::write(&tmp, serde_json::to_string_pretty(c).map_err(|e| e.to_string())? + "\n").map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    let r = std::fs::rename(&tmp, &p).map_err(|e| format!("cannot replace {}: {e}", p.display()));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// Fold one fresh probe result into the cache as it stands now (re-read
/// under the lock, so a probe that took seconds cannot overwrite a scan
/// that finished meanwhile with its stale copy).
fn cache_update(entry: &FileEntry) {
    let _g = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut c = load_cache();
    c.files.retain(|f| !f.path.eq_ignore_ascii_case(&entry.path));
    c.files.push(entry.clone());
    let _ = write_cache_locked(&c);
}

// ---------------------------------------------------------------- where to look

/// One registry VSTPluginsPath value (HKLM or HKCU): where installers say
/// plugins go.
fn registry_value(root: windows::Win32::System::Registry::HKEY, sub: windows::core::PCWSTR, name: windows::core::PCWSTR) -> Option<PathBuf> {
    use windows::Win32::System::Registry::*;
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(root, sub, 0, KEY_READ, &mut key).0 != 0 {
            return None;
        }
        let mut ty = REG_VALUE_TYPE(0);
        let mut len: u32 = 0;
        let _ = RegQueryValueExW(key, name, None, Some(&mut ty as *mut _), None, Some(&mut len as *mut u32));
        let mut buf = vec![0u16; len as usize / 2 + 2];
        let mut got = (buf.len() * 2) as u32;
        let r = RegQueryValueExW(key, name, None, Some(&mut ty as *mut _), Some(buf.as_mut_ptr() as *mut u8), Some(&mut got as *mut u32));
        let _ = RegCloseKey(key);
        if r.0 != 0 {
            return None;
        }
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..end]);
        (!s.trim().is_empty()).then(|| PathBuf::from(s.trim()))
    }
}

/// HKLM\SOFTWARE\VST, value VSTPluginsPath: where installers say plugins go.
fn registry_root() -> Option<PathBuf> {
    use windows::core::w;
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    registry_value(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\VST"), w!("VSTPluginsPath"))
}

/// The per-user twin: HKCU\SOFTWARE\VST, value VSTPluginsPath.
fn registry_root_user() -> Option<PathBuf> {
    use windows::core::w;
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    registry_value(HKEY_CURRENT_USER, w!("SOFTWARE\\VST"), w!("VSTPluginsPath"))
}

/// The folders to scan now: the standard ones (always) and the custom one, as the settings say.
pub fn roots() -> Vec<PathBuf> {
    crate::settings::load().vst2_folders(system_roots())
}

/// Where VST2 plugins usually live, only the folders that exist.
pub fn system_roots() -> Vec<PathBuf> {
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let common = std::env::var("CommonProgramFiles").unwrap_or_else(|_| format!(r"{pf}\Common Files"));
    let mut v = vec![
        PathBuf::from(&pf).join("VSTPlugins"),
        PathBuf::from(&pf).join("Steinberg").join("VSTPlugins"),
        PathBuf::from(&common).join("VST2"),
        PathBuf::from(&common).join("Steinberg").join("VST2"),
    ];
    v.extend(registry_root());
    v.extend(registry_root_user());
    let mut seen: Vec<String> = Vec::new();
    v.retain(|p| {
        let k = p.to_string_lossy().to_lowercase();
        let new = p.is_dir() && !seen.contains(&k);
        seen.push(k);
        new
    });
    v
}

/// Every .dll under `root`.
pub fn find_plugins(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                // Deep enough for vendor subfolders (the probe cost is per
                // DLL, not per folder), shallow enough that a junction
                // cycle cannot walk forever.
                if depth < 8 {
                    stack.push((p, depth + 1));
                }
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn modified(p: &Path) -> u64 {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)
}

/// `(length, hash)` fingerprint of a file: its length plus a cheap hash of
/// the first and last 64 KiB. Modification time alone (whole seconds) lets
/// a same-second or timestamp-preserved replacement keep a stale entry.
fn fingerprint(p: &Path) -> (u64, u64) {
    use std::io::{Read, Seek, SeekFrom};
    let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let mut h = fnv1a(&size.to_le_bytes());
    let Ok(mut f) = std::fs::File::open(p) else { return (size, h) };
    let mut buf = vec![0u8; 65_536];
    let head = f.read(&mut buf).unwrap_or(0);
    h = fnv1a(&buf[..head]);
    if size > 65_536 {
        if f.seek(SeekFrom::Start(size - 65_536)).is_ok() {
            let tail = f.read(&mut buf).unwrap_or(0);
            let mut acc = h;
            for &b in &buf[..tail] {
                acc ^= b as u64;
                acc = acc.wrapping_mul(0x0000_0100_0000_01b3);
            }
            h = fnv1a(&size.to_le_bytes()) ^ acc;
        }
    }
    (size, h)
}

/// Does this cache entry still describe the file on disk right now?
fn entry_matches(e: &FileEntry, path: &str, modified: u64, size: u64, hash: u64) -> bool {
    e.path == path && e.modified == modified && e.size == size && e.hash == hash
}

/// The PE machine type in a file header, if the bytes are a PE image:
/// 0x014c is 32-bit x86, 0x8664 is 64-bit x64.
fn machine_in(b: &[u8]) -> Option<u16> {
    if b.len() < 0x40 || &b[..2] != b"MZ" {
        return None;
    }
    let at = u32::from_le_bytes(b[0x3c..0x40].try_into().ok()?) as usize;
    if at + 6 > b.len() || &b[at..at + 4] != b"PE\0\0" {
        return None;
    }
    Some(u16::from_le_bytes([b[at + 4], b[at + 5]]))
}

fn pe_machine(p: &Path) -> Option<u16> {
    use std::io::Read;
    let mut head = vec![0u8; 8192];
    let n = std::fs::File::open(p).ok()?.read(&mut head).ok()?;
    head.truncate(n);
    machine_in(&head)
}

// ---------------------------------------------------------------- probing

/// Open one plugin in this process and describe it as one line of JSON. This
/// is what the `probe2` child prints; call it in-process only for plugins
/// that are already trusted.
pub fn probe_here(p: &Path) -> Value {
    let path = p.to_path_buf();
    // Timed, so a plugin wedged in its entry point reports instead of
    // hanging the child (the parent scanner kills it at its own timeout).
    let r = crate::vst3::on_ui_timeout(20, move || -> Result<Facts, String> {
        let inst = std::sync::Arc::new(Instance::load(&path, 48_000.0)?);
        let f = inst.facts.clone();
        // Exercise the risky paths here, in the child, so a plugin that
        // only crashes on its first real block, its saved settings or its
        // window is caught by the scan instead of by the live app: run a
        // little silence, round-trip its own saved settings, and open and
        // close its window without showing it.
        {
            let mut runner = Runner::new(std::sync::Arc::clone(&inst));
            for frames in [256usize, 128usize] {
                let mut buf = vec![0.0f32; frames * 2];
                runner.process_events(&mut buf, 2, &[]);
            }
        }
        if let Ok(saved) = inst.state() {
            if !saved.is_empty() {
                let _ = inst.set_state(&saved);
            }
        }
        if inst.has_editor() {
            if let Ok(hwnd) = super::editor::open(std::sync::Arc::clone(&inst), "Etcher probe", false, Box::new(|_| {})) {
                if hwnd != 0 {
                    super::editor::close(hwnd);
                }
            }
        }
        drop(inst);
        Ok(f)
    })
    .unwrap_or_else(|| Err("did not answer within 20 s".into()));
    match r {
        Err(e) => json!({"error": e}),
        Ok(f) if f.shell => json!({"error": "is a shell plugin, which holds several plugins and is not supported"}),
        // A plugin that takes no sound in can only be an instrument, even when
        // it forgot to say so.
        Ok(f) => json!({
            "uid": uid_string(f.uid),
            "name": f.name,
            "vendor": f.vendor,
            "version": f.version,
            "inputs": f.inputs,
            "outputs": f.outputs,
            "params": f.params,
            "chunks": f.chunks,
            "editor": f.editor,
            "instrument": f.synth || f.inputs < 1,
        }),
    }
}

pub const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Describe one file by opening it in a hidden child process.
pub fn probe_child(p: &Path, timeout: Duration) -> FileEntry {
    let (size, hash) = fingerprint(p);
    let mut e = FileEntry { path: p.to_string_lossy().to_string(), modified: modified(p), size, hash, ..Default::default() };
    // A 32-bit DLL cannot load in this 64-bit app at all; say so without a
    // doomed probe (and without listing it as broken).
    if pe_machine(p) == Some(0x014c) {
        e.error = "32-bit plugin, which a 64-bit app cannot load".into();
        return e;
    }
    match crate::vst3::scan::child_json("probe2", p, timeout) {
        Ok(v) => match serde_json::from_value::<FileEntry>(v) {
            Ok(got) => {
                e = FileEntry { path: e.path, modified: e.modified, size: e.size, hash: e.hash, ..got };
                if parse_uid(&e.uid).is_none() {
                    e.error = "gave no plugin number".into();
                }
            }
            Err(x) => e.error = x.to_string(),
        },
        Err(x) => e.error = x,
    }
    e
}

static SCANNING: AtomicBool = AtomicBool::new(false);
static LAST_ERROR: Mutex<String> = Mutex::new(String::new());

pub fn scanning() -> bool {
    SCANNING.load(Ordering::Relaxed)
}

pub fn last_error() -> String {
    LAST_ERROR.lock().unwrap().clone()
}

/// Scan every VST2 folder. `full` opens every file again; otherwise files that
/// have not changed keep their last result.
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
                let (size, hash) = fingerprint(p);
                if !full {
                    if let Some(e) = old.files.iter().find(|e| entry_matches(e, &path, m, size, hash) && !e.error.contains("did not answer") && !e.error.contains("crashed") && !e.error.contains("is an instrument, not an effect")) {
                        results.lock().unwrap().push(e.clone());
                        continue;
                    }
                }
                let entry = probe_child(p, PROBE_TIMEOUT);
                if entry.error.is_empty() {
                    say(&format!("{}: {} ({})", path, entry.name, entry.uid));
                } else {
                    say(&format!("{}: {}", path, entry.error));
                }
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

/// Where a chain step's plugin is. A saved path wins when it is a probed
/// plugin or can be probed now; otherwise the plugin number is looked up in
/// the scan, running one if it is unknown.
pub fn locate(uid: &str, path: &str) -> Result<FileEntry, String> {
    let want = parse_uid(uid);
    let cache = load_cache();
    if !path.trim().is_empty() {
        let p = Path::new(path.trim());
        if p.is_file() {
            let (size, hash) = fingerprint(p);
            if let Some(e) = cache.find_path(path.trim()) {
                if want.is_none_or(|w| parse_uid(&e.uid) == Some(w)) && entry_matches(e, &e.path, modified(p), size, hash) {
                    return Ok(e.clone());
                }
            }
            let e = probe_child(p, PROBE_TIMEOUT);
            if e.error.is_empty() {
                if let Some(w) = want {
                    if parse_uid(&e.uid) != Some(w) {
                        return Err(format!("{path} is plugin {}, not {}", e.uid, uid_string(w)));
                    }
                }
                cache_update(&e);
                return Ok(e);
            }
            if want.is_none() {
                return Err(format!("{path}: {}", e.error));
            }
        } else if want.is_none() {
            return Err(format!("{path} is not installed"));
        }
    }
    let Some(w) = want else { return Err("this step has no plugin number or file".into()) };
    if let Some(e) = cache.find_uid(w) {
        return Ok(e.clone());
    }
    let c = scan(false, &|_| {})?;
    c.find_uid(w).cloned().ok_or_else(|| format!("VST2 plugin {} is not installed", uid_string(w)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, uid: &str, error: &str) -> FileEntry {
        FileEntry { path: path.into(), uid: uid.into(), name: path.into(), error: error.into(), ..Default::default() }
    }

    #[test]
    fn only_working_plugins_are_listed() {
        let c = Cache {
            scanned: 0,
            files: vec![
                entry("b.dll", "2", ""),
                entry("a.dll", "1", ""),
                entry("helper.dll", "", "is not a VST2 plugin (no VSTPluginMain)"),
                entry("bad.dll", "", "crashed while loading"),
            ],
        };
        let names: Vec<_> = c.plugins().into_iter().map(|p| p.path).collect();
        assert_eq!(names, ["a.dll", "b.dll"]);
        // A library with no plugin entry point is normal; a crash is worth showing.
        assert_eq!(c.failed().len(), 1);
        assert!(c.find_path("A.DLL").is_some());
        assert!(c.find_path("helper.dll").is_none());
    }

    #[test]
    fn instruments_are_listed_and_marked() {
        let mut synth = entry("synth.dll", "3", "");
        synth.instrument = true;
        let c = Cache { scanned: 0, files: vec![synth, entry("fx.dll", "4", "")] };
        let all = c.plugins();
        assert_eq!(all.iter().map(|p| (p.path.as_str(), p.instrument)).collect::<Vec<_>>(), vec![("fx.dll", false), ("synth.dll", true)]);
        // An effect's JSON has no instrument field, so old pages see no change.
        assert!(serde_json::to_value(&all[0]).unwrap().get("instrument").is_none());
        assert_eq!(serde_json::to_value(&all[1]).unwrap()["instrument"], true);
        // A probe's answer for an instrument reads back as one.
        let got: FileEntry = serde_json::from_value(json!({"uid": "3", "name": "S", "instrument": true})).unwrap();
        assert!(got.instrument);
    }

    #[test]
    fn cache_sits_beside_plugins_json() {
        let p = cache_path();
        assert!(p.file_name().unwrap().to_string_lossy().ends_with("-vst2.json"));
    }

    #[test]
    fn pe_machine_reads_the_header() {
        let mut b = vec![0u8; 512];
        b[..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&128u32.to_le_bytes());
        assert_eq!(machine_in(&b), None);
        b[128..132].copy_from_slice(b"PE\0\0");
        b[132..134].copy_from_slice(&0x014cu16.to_le_bytes());
        assert_eq!(machine_in(&b), Some(0x014c));
        b[132..134].copy_from_slice(&0x8664u16.to_le_bytes());
        assert_eq!(machine_in(&b), Some(0x8664));
        assert_eq!(machine_in(&b[..64]), None);
        assert_eq!(machine_in(b"not a pe file at all, nope"), None);
    }

    #[test]
    fn same_second_replacement_with_a_new_size_reprobes() {
        let mut e = entry("a.dll", "1", "");
        e.modified = 100;
        e.size = 10;
        e.hash = 42;
        assert!(entry_matches(&e, "a.dll", 100, 10, 42));
        // Same second, different file: size (and hash) say so.
        assert!(!entry_matches(&e, "a.dll", 100, 11, 42));
        assert!(!entry_matches(&e, "a.dll", 100, 10, 43));
        assert!(!entry_matches(&e, "a.dll", 101, 10, 42));
    }

    #[test]
    fn thirty_two_bit_plugins_are_not_listed_as_broken() {
        let c = Cache {
            scanned: 0,
            files: vec![
                entry("old.dll", "", "32-bit plugin, which a 64-bit app cannot load"),
                entry("bad.dll", "", "crashes instantly"),
            ],
        };
        let failed = c.failed();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, "bad.dll");
    }
}
