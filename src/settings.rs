//! The app's own settings and data files, kept in %APPDATA%\Etcher.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_DWORD,
    RRF_RT_REG_SZ,
};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub maximized: bool,
}

/// The settings file format this build reads and writes. A file with a
/// higher version was written by a newer Etcher: it is kept aside and
/// refused, never read or overwritten.
pub const SETTINGS_VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Settings file format version. Old files without it are version 1.
    pub version: u32,
    /// dark, light or system
    pub mode: String,
    pub dark_theme: String,
    pub light_theme: String,
    /// "theme" uses the theme's own accent; otherwise a colour role name.
    pub accent: String,
    pub accent2: String,
    /// acrylic (glass) or solid
    pub material: String,
    /// How much of the theme colour sits over the glass, 0.3-1.0.
    pub tint: f32,
    /// native (the Windows title bar) or custom (Etcher's own)
    pub titlebar: String,
    /// sharp, soft or round
    pub radius: String,
    /// mono (FiraCode) or sans (Segoe UI Variable)
    pub font: String,
    /// Text size as a percentage.
    pub scale: u32,
    /// Whole-window zoom as a percentage (Ctrl+Plus, Ctrl+Minus, Ctrl+0).
    pub zoom: u32,
    /// compact or comfy
    pub density: String,
    pub reduce_motion: bool,
    /// Corner size in px when radius is "custom".
    pub radius_px: u32,
    /// Font family name when font is "custom".
    pub font_name: String,
    /// Audio buffer in ms: lower is less delay, higher is safer.
    pub latency_ms: u32,
    pub asio_device: String,
    /// Sample rate (Hz) the ASIO driver should run at; 0 asks for the
    /// driver's own current rate.
    pub asio_sample_rate: u32,
    /// Solo-listen (cue) output device, bare name like `Master.to` ("default"
    /// allowed), empty for off (solo silences the main mix, as today).
    pub cue_device: String,
    /// Run the strips' effects on several cores at once.
    pub parallel_mix: bool,
    /// Seconds a plug-in must be silent, in and out, before it sleeps.
    /// 0 never lets one sleep.
    pub plugin_sleep_s: u32,
    /// Let a plug-in go when it is switched off. Off (the default) keeps it
    /// loaded, so switching it on is instant; on saves its memory.
    pub plugin_unload_off: bool,
    /// Plug-in delay compensation: hold latent strips back so every track
    /// lines up at the master. Off by default (opt-in): on would add delay
    /// to every other track whenever anything latent is in the set.
    pub pdc_on: bool,
    /// Save every mixer and routing change to disk as it happens. Off (the
    /// default, like Live) keeps changes in memory, with the unsaved dot on
    /// File and the set name, until Ctrl+S; the saved set file stays the save
    /// point File > Revert to Saved goes back to. A clean quit still writes the
    /// live session, but a crash or kill loses changes waiting in memory.
    pub autosave: bool,
    /// Open real Windows playing devices for Etcher alone.
    pub exclusive_mode: bool,
    pub close_to_tray: bool,
    pub minimize_to_tray: bool,
    pub start_hidden: bool,
    pub start_with_windows: bool,
    pub start_routing: bool,
    /// Scan the standard VST3 folders (on by default, as before).
    pub vst3_system_folders: bool,
    /// Also scan one folder of the user's choice for VST3 plug-ins.
    pub vst3_custom_on: bool,
    pub vst3_custom_dir: String,
    /// Also scan one folder of the user's choice for VST2 plug-ins.
    pub vst2_custom_on: bool,
    pub vst2_custom_dir: String,
    /// Solo works like Live: a click solos one track alone, Ctrl-click adds
    /// more. Off (the default): a click adds, Ctrl-click solos one alone.
    pub solo_exclusive: bool,
    /// How long messages stay up: short, normal or long.
    pub toast_len: String,
    /// How long a meter's peak line waits before it drops: off, short, long
    /// or always (it stays until the peak readout is clicked).
    pub meter_hold: String,
    /// How fast the meters fall back: slow, normal or fast.
    pub meter_fall: String,
    /// How often (ms) the page looks for changes. The page never goes below
    /// 50 ms, so a bad value can't melt it.
    pub page_tick_ms: u32,
    /// How often (ms) the Sets list refreshes itself.
    pub sets_poll_ms: u32,
    /// How often (ms) a playing clip's progress is checked.
    pub clip_poll_ms: u32,
    /// How many undo steps are kept (Live's Undo History depth).
    pub undo_depth: u32,
    /// The most plug-ins shown at once in a browser search.
    pub plugin_cap: u32,
    /// How much sound (ms) Beat Repeat can repeat from. Sized when a device
    /// is built, so a change applies to devices built after it.
    pub beat_repeat_history_ms: u32,
    /// The longest take (ms) the Looper can record. Sized when a device is
    /// built, so a change applies to devices built after it.
    pub looper_max_ms: u32,
    /// Tempo in beats per minute for synced effects and plug-ins.
    pub tempo_bpm: u32,
    /// Hides Etcher's own windows from clips, recordings and screen shares.
    /// You still see and use them. Off until asked.
    pub streamer_mode: bool,
    pub window: Option<WindowRect>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            mode: "dark".into(),
            dark_theme: "mocha".into(),
            light_theme: "latte".into(),
            accent: "theme".into(),
            accent2: "theme".into(),
            material: "acrylic".into(),
            tint: 0.62,
            titlebar: "native".into(),
            radius: "soft".into(),
            font: "mono".into(),
            scale: 100,
            zoom: 100,
            density: "comfy".into(),
            reduce_motion: false,
            radius_px: 12,
            font_name: String::new(),
            latency_ms: 20,
            asio_device: String::new(),
            asio_sample_rate: 0,
            cue_device: String::new(),
            parallel_mix: true,
            plugin_sleep_s: 30,
            plugin_unload_off: false,
            pdc_on: false,
            autosave: false,
            exclusive_mode: false,
            close_to_tray: true,
            minimize_to_tray: false,
            start_hidden: false,
            start_with_windows: false,
            start_routing: false,
            vst3_system_folders: true,
            vst3_custom_on: false,
            vst3_custom_dir: String::new(),
            vst2_custom_on: false,
            vst2_custom_dir: String::new(),
            solo_exclusive: false,
            toast_len: "normal".into(),
            meter_hold: "short".into(),
            meter_fall: "normal".into(),
            page_tick_ms: 150,
            sets_poll_ms: 3000,
            clip_poll_ms: 800,
            undo_depth: 100,
            plugin_cap: 200,
            beat_repeat_history_ms: 2500,
            looper_max_ms: 20000,
            tempo_bpm: 120,
            streamer_mode: false,
            window: None,
        }
    }
}

impl Settings {
    /// Pull every value back into range so a hand-edited file can't break the app.
    pub fn sanitize(mut self) -> Self {
        // Fallbacks come from the one defaults table, so this list and
        // `Default` can never drift apart.
        let d = Settings::default();
        let pick = |v: &str, ok: &[&str], fb: &str| if ok.contains(&v) { v.to_string() } else { fb.to_string() };
        self.mode = pick(&self.mode, &["dark", "light", "system"], &d.mode);
        // Only the two materials the page offers (ui/js/look.js): a saved
        // mica or tabbed reads as glass, exactly as the page already treats it.
        self.material = pick(&self.material, &["acrylic", "solid"], &d.material);
        self.titlebar = pick(&self.titlebar, &["native", "custom"], &d.titlebar);
        self.radius = pick(&self.radius, &["sharp", "soft", "round", "custom"], &d.radius);
        self.font = pick(&self.font, &["mono", "sans", "custom"], &d.font);
        self.density = pick(&self.density, &["compact", "comfy"], &d.density);
        self.toast_len = pick(&self.toast_len, &["short", "normal", "long"], &d.toast_len);
        self.meter_hold = pick(&self.meter_hold, &["off", "short", "long", "always"], &d.meter_hold);
        self.meter_fall = pick(&self.meter_fall, &["slow", "normal", "fast"], &d.meter_fall);
        // The theme and accent names the page offers (ui/js/look.js): any
        // other name would render as a fallback with nothing selected.
        self.dark_theme = pick(&self.dark_theme, &["mocha", "macchiato", "frappe", "oled", "tokyo", "rosepine", "nord", "gruvbox", "dracula"], &d.dark_theme);
        self.light_theme = pick(&self.light_theme, &["latte", "dawn", "solarized", "snow"], &d.light_theme);
        if !self.tint.is_finite() {
            self.tint = d.tint;
        }
        self.tint = self.tint.clamp(0.3, 1.0);
        self.scale = self.scale.clamp(85, 130);
        self.zoom = self.zoom.clamp(50, 200);
        self.page_tick_ms = self.page_tick_ms.clamp(50, 1000);
        self.sets_poll_ms = self.sets_poll_ms.clamp(500, 30000);
        self.clip_poll_ms = self.clip_poll_ms.clamp(200, 10000);
        self.undo_depth = self.undo_depth.clamp(1, 500);
        self.plugin_cap = self.plugin_cap.clamp(10, 2000);
        self.plugin_sleep_s = self.plugin_sleep_s.min(3600);
        self.beat_repeat_history_ms = self.beat_repeat_history_ms.clamp(1000, 10000);
        self.looper_max_ms = self.looper_max_ms.clamp(1000, 120000);
        self.tempo_bpm = self.tempo_bpm.clamp(30, 300);
        self.radius_px = self.radius_px.min(28);
        self.latency_ms = self.latency_ms.clamp(3, 100);
        if let Some(w) = &mut self.window {
            w.w = w.w.clamp(380, 16384);
            w.h = w.h.clamp(400, 16384);
        }
        self.font_name = self.font_name.chars().filter(|c| c.is_alphanumeric() || " -_.".contains(*c)).take(64).collect::<String>().trim().to_string();
        if self.font == "custom" && self.font_name.is_empty() {
            self.font = d.font.clone();
        }
        let colour = |s: &mut String, fb: &str| {
            let hex = s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit());
            let named = ["theme", "blue", "sapphire", "sky", "teal", "green", "yellow", "peach", "red", "pink", "mauve", "lavender"].contains(&s.as_str());
            if hex {
                *s = s.to_ascii_lowercase();
            } else if !named {
                *s = fb.to_string();
            }
        };
        colour(&mut self.accent, &d.accent);
        colour(&mut self.accent2, &d.accent2);
        let dir = |s: &mut String| {
            *s = s.trim().trim_matches('"').trim().to_string();
            if s.len() > 520 || s.chars().any(|c| c.is_control()) {
                s.clear();
            }
        };
        dir(&mut self.vst3_custom_dir);
        dir(&mut self.vst2_custom_dir);
        // Device names are bare names, never checked against the live device
        // list: a stale name behaves like a stale strip output.
        let bare_name = |s: &mut String| {
            *s = s.trim().trim_matches('"').trim().to_string();
            if s.len() > 160 || s.chars().any(|c| c.is_control()) {
                s.clear();
            }
        };
        bare_name(&mut self.asio_device);
        bare_name(&mut self.cue_device);
        // The wanted ASIO rate is 0 (the driver's own) or a rate drivers
        // actually run at; anything else would only fail at load time.
        if self.asio_sample_rate != 0
            && ![8_000, 11_025, 16_000, 22_050, 32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000, 705_600, 768_000].contains(&self.asio_sample_rate)
        {
            self.asio_sample_rate = 0;
        }
        if self.version == 0 {
            self.version = SETTINGS_VERSION;
        }
        self
    }

    /// The folders to look in for VST3 plug-ins right now.
    pub fn vst3_folders(&self, system: Vec<PathBuf>) -> Vec<PathBuf> {
        plugin_folders(system, self.vst3_system_folders, self.vst3_custom_on, &self.vst3_custom_dir)
    }

    /// The folders to look in for VST2 plug-ins right now. The standard
    /// VST2 folders are always on, as before.
    pub fn vst2_folders(&self, system: Vec<PathBuf>) -> Vec<PathBuf> {
        plugin_folders(system, true, self.vst2_custom_on, &self.vst2_custom_dir)
    }

    /// Whether the window should be dark right now.
    pub fn is_dark(&self) -> bool {
        match self.mode.as_str() {
            "light" => false,
            "system" => !system_light(),
            _ => true,
        }
    }
}

fn same_folder(a: &std::path::Path, b: &std::path::Path) -> bool {
    let n = |p: &std::path::Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase().replace('/', "\\");
    n(a) == n(b)
}

/// Which folders to scan: the standard ones when `use_system` is on, plus the
/// custom one when it is on and set. Folders that are missing, and repeats of
/// a folder already in the list (any letter case, with or without a trailing
/// slash), are left out. The order is standard folders first, then custom.
pub fn plugin_folders(system: Vec<PathBuf>, use_system: bool, custom_on: bool, custom: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if p.is_dir() && !out.iter().any(|o| same_folder(o, &p)) {
            out.push(p);
        }
    };
    if use_system {
        for p in system {
            add(p);
        }
    }
    let c = custom.trim();
    if custom_on && !c.is_empty() {
        add(PathBuf::from(c));
    }
    out
}

fn appdata() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

pub fn dir() -> PathBuf {
    appdata().join("Etcher")
}

pub fn path() -> PathBuf {
    dir().join("settings.json")
}

/// ETCHER_ROUTES points the app at a different route file (used for silent tests).
pub fn routes_path() -> PathBuf {
    if let Ok(p) = std::env::var("ETCHER_ROUTES") {
        return PathBuf::from(p);
    }
    dir().join("routing.json")
}

/// ETCHER_EFFECTS points the app at a different effects file.
pub fn effects_path() -> PathBuf {
    if let Ok(p) = std::env::var("ETCHER_EFFECTS") {
        return PathBuf::from(p);
    }
    dir().join("effects.json")
}

pub fn port_path() -> PathBuf {
    dir().join("port")
}

/// First run: create the folder, bring over settings and routes from the app's
/// old name (Mocha Audio), and drop in the starting route table and effects, so
/// the app works without anything beside the exe.
pub fn seed() {
    let _ = std::fs::create_dir_all(dir());
    let old = appdata().join("Mocha Audio"); // the old name
    for f in ["settings.json", "routing.json", "effects.json"] {
        let (from, to) = (old.join(f), dir().join(f));
        if from.exists() && !to.exists() {
            match std::fs::copy(&from, &to) {
                Ok(_) => crate::applog::info("settings", format!("Copied {f} from the previous installation.")),
                Err(e) => crate::applog::warn("settings", format!("Could not copy {f} from the previous installation ({e}).")),
            }
        }
    }
    let r = dir().join("routing.json");
    if !r.exists() {
        let _ = std::fs::write(&r, include_str!("../routing.json"));
        crate::applog::info("settings", "First run: put in the starting route table.");
    }
    let e = dir().join("effects.json");
    if !e.exists() {
        let _ = crate::fx::save(&e, &crate::fx::seed());
        crate::applog::info("settings", "First run: put in the starting effects.");
    }
}

/// Keys older files carry that mean nothing any more. They are dropped
/// with a note at load instead of failing the whole file.
const LEGACY_KEYS: [&str; 2] = ["side_collapsed", "side_w"];

fn stamp() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn broken_aside_slot() -> &'static std::sync::Mutex<Option<PathBuf>> {
    static SLOT: std::sync::OnceLock<std::sync::Mutex<Option<PathBuf>>> = std::sync::OnceLock::new();
    SLOT.get_or_init(|| std::sync::Mutex::new(None))
}

/// Where an unreadable settings file was kept, when that has happened this
/// run. The page can show it, so the owner knows where the old file went.
pub fn broken_aside() -> Option<PathBuf> {
    broken_aside_slot().lock().unwrap().clone()
}

fn note_broken_aside(p: PathBuf) {
    *broken_aside_slot().lock().unwrap() = Some(p);
}

fn warn_slot() -> &'static std::sync::Mutex<Vec<String>> {
    static SLOT: std::sync::OnceLock<std::sync::Mutex<Vec<String>>> = std::sync::OnceLock::new();
    SLOT.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Log a settings warning once per run for each distinct `key`. load() runs
/// again for every plug-in scan, so an unchanged oddity in the file must not
/// fill the log on every scan.
fn warn_once(key: &str, msg: String) {
    {
        let mut seen = warn_slot().lock().unwrap();
        if seen.iter().any(|k| k == key) {
            return;
        }
        seen.push(key.to_string());
    }
    crate::applog::warn("settings", msg);
}

/// A timestamped copy of `p` beside it, never overwriting an earlier copy:
/// `settings.broken-<stamp>.json` (then `-1`, `-2`, ... within the second).
pub fn copy_aside(p: &Path) -> Option<PathBuf> {
    let stamp = stamp();
    let mut dest = p.with_extension(format!("broken-{stamp}.json"));
    let mut n = 1;
    while dest.exists() {
        dest = p.with_extension(format!("broken-{stamp}-{n}.json"));
        n += 1;
    }
    std::fs::copy(p, &dest).ok().map(|_| dest)
}

/// copy_aside, but only once per distinct file content this run (same path,
/// length and modification time), however often load() is called.
fn copy_aside_once(p: &Path) -> Option<PathBuf> {
    static LAST: std::sync::Mutex<Option<(PathBuf, u64, Option<std::time::SystemTime>, PathBuf)>> =
        std::sync::Mutex::new(None);
    let meta = std::fs::metadata(p).ok()?;
    let key = (p.to_path_buf(), meta.len(), meta.modified().ok());
    {
        let last = LAST.lock().unwrap();
        if let Some((lp, llen, lmtime, dest)) = &*last {
            if *lp == key.0 && *llen == key.1 && *lmtime == key.2 {
                return Some(dest.clone());
            }
        }
    }
    let dest = copy_aside(p)?;
    *LAST.lock().unwrap() = Some((key.0, key.1, key.2, dest.clone()));
    Some(dest)
}

/// Salvage a settings file that parse_file refused only because one field is
/// the wrong type: every field that reads cleanly on its own is kept, and the
/// rest are named in `dropped` and fall back to the defaults. A newer
/// version, non-JSON and non-objects are not salvaged at all.
fn salvage(raw: &str) -> Option<(Settings, Vec<String>)> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    if newer_version(&v).is_some() {
        return None;
    }
    let obj = v.as_object()?;
    let known = known_keys();
    let mut clean = serde_json::Map::new();
    let mut dropped: Vec<String> = Vec::new();
    for (k, val) in obj {
        if LEGACY_KEYS.contains(&k.as_str()) || !known.contains(k) {
            continue;
        }
        let mut trial = clean.clone();
        trial.insert(k.clone(), val.clone());
        if serde_json::from_value::<Settings>(serde_json::Value::Object(trial.clone())).is_ok() {
            clean = trial;
        } else {
            dropped.push(k.clone());
        }
    }
    let s: Settings = serde_json::from_value(serde_json::Value::Object(clean)).ok()?;
    dropped.sort();
    Some((s.sanitize(), dropped))
}

/// Move an unreadable file aside and use the usual settings. Moving it is
/// what makes this a once-only step however often load() runs.
fn move_aside(p: &Path, msg: String) -> Settings {
    let aside = p.with_extension(format!("broken-{}.json", stamp()));
    if std::fs::rename(p, &aside).is_ok() {
        note_broken_aside(aside.clone());
        crate::applog::warn("settings", format!("{msg} Kept the file as {} and started with the usual settings.", aside.display()));
    } else {
        crate::applog::warn("settings", format!("{msg} Started with the usual settings."));
    }
    Settings::default().sanitize()
}

/// Settings are a few KB of JSON; anything far bigger is not one of ours.
const MAX_SETTINGS_BYTES: usize = 1_048_576;

/// The top-level keys this build understands, read off the defaults table
/// so the list can never drift from the struct.
fn known_keys() -> Vec<String> {
    match serde_json::to_value(Settings::default()) {
        Ok(serde_json::Value::Object(m)) => m.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

fn newer_version(v: &serde_json::Value) -> Option<u64> {
    match v.get("version").and_then(|x| x.as_u64()) {
        Some(n) if n > SETTINGS_VERSION as u64 => Some(n),
        _ => None,
    }
}

/// Parse a settings object from the page. Unlike the file on disk, this
/// refuses: an unknown key or a newer version is an error, so a typo'd or
/// newer choice can never vanish silently.
pub fn from_value_strict(v: serde_json::Value) -> Result<Settings, String> {
    let Some(obj) = v.as_object() else {
        return Err("settings: expected a settings object".to_string());
    };
    if let Some(n) = newer_version(&v) {
        return Err(format!("settings: those settings were made by a newer Etcher (version {n}); update Etcher to use them"));
    }
    let known = known_keys();
    let mut unknown: Vec<String> = obj.keys().filter(|k| !known.contains(*k)).cloned().collect();
    if !unknown.is_empty() {
        unknown.sort();
        let what = if unknown.len() == 1 { "key" } else { "keys" };
        return Err(format!("settings: unknown {what}: {}", unknown.join(", ")));
    }
    let s: Settings = serde_json::from_value(v).map_err(|e| format!("settings: {e}"))?;
    Ok(s.sanitize())
}

/// Parse the settings file's text. Unknown keys are dropped with a warning
/// (one typo must not lose every other preference); a newer version, bad
/// JSON or a wrongly typed field is an error for the caller to keep aside.
fn parse_file(raw: &str) -> Result<Settings, String> {
    let mut v: serde_json::Value = serde_json::from_str(raw).map_err(|e| format!("That settings file could not be read ({e})"))?;
    if let Some(n) = newer_version(&v) {
        return Err(format!("That settings file was made by a newer Etcher (version {n})"));
    }
    let material_old = v
        .get("material")
        .and_then(|x| x.as_str())
        .filter(|m| *m == "mica" || *m == "tabbed")
        .map(|m| m.to_string());
    let Some(obj) = v.as_object_mut() else {
        return Err("That settings file is not a settings object".to_string());
    };
    let known = known_keys();
    let mut dropped: Vec<String> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    for k in obj.keys().cloned().collect::<Vec<_>>() {
        if LEGACY_KEYS.contains(&k.as_str()) {
            dropped.push(k);
        } else if !known.contains(&k) {
            unknown.push(k);
        }
    }
    for k in dropped.iter().chain(unknown.iter()) {
        obj.remove(k);
    }
    if !dropped.is_empty() {
        dropped.sort();
        warn_once(
            &format!("legacy:{}", dropped.join(",")),
            format!("Dropped old settings that are no longer used: {}", dropped.join(", ")),
        );
    }
    if !unknown.is_empty() {
        unknown.sort();
        warn_once(
            &format!("unknown:{}", unknown.join(",")),
            format!("Ignored settings this Etcher does not know (a typo, or from a newer Etcher): {}", unknown.join(", ")),
        );
    }
    if let Some(m) = material_old {
        warn_once(
            "material-migration",
            format!("The settings file asks for the \"{m}\" window look, which this Etcher no longer offers; using glass instead."),
        );
    }
    let s: Settings = serde_json::from_value(v).map_err(|e| format!("That settings file could not be read ({e})"))?;
    Ok(s.sanitize())
}

fn load_path(p: &Path) -> Settings {
    if let Ok(m) = std::fs::metadata(p) {
        if m.len() as usize > MAX_SETTINGS_BYTES {
            return move_aside(
                p,
                format!("{} is {} of text, far more than a settings file; it was not read as settings.", p.display(), m.len()),
            );
        }
    }
    let raw = match std::fs::read_to_string(p) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default().sanitize(),
        Err(e) => return move_aside(p, format!("Couldn't read {} ({e}).", p.display())),
    };
    if raw.len() > MAX_SETTINGS_BYTES {
        return move_aside(
            p,
            format!("{} is {} of text, far more than a settings file; it was not read as settings.", p.display(), raw.len()),
        );
    }
    match parse_file(&raw) {
        Ok(s) => s,
        Err(e) => match salvage(&raw) {
            // One mistyped field must not lose the rest: keep a copy of the
            // file exactly as it was (once per run, however often load()
            // runs) and keep everything readable. The file stays in place,
            // so later loads salvage the same way instead of seeing the
            // defaults; the next save rewrites it clean, salvaged values
            // and all. Nothing is overwritten before the copy exists.
            Some((s, dropped)) => {
                let kept = match copy_aside_once(p) {
                    Some(a) => {
                        note_broken_aside(a.clone());
                        format!("A copy of the file as it was is {}", a.display())
                    }
                    None => "The file itself is unchanged".to_string(),
                };
                warn_once(
                    &format!("salvage:{}:{}", p.display(), dropped.join(",")),
                    format!(
                        "{e}. Everything else in {} was kept; only {} went back to the usual setting. {kept}.",
                        p.display(),
                        dropped.join(", ")
                    ),
                );
                s
            }
            // Kept aside, never overwritten: the next save must not be the
            // thing that destroys the only copy. Moving the file is also
            // what makes this a once-only step however often load() runs.
            None => move_aside(p, format!("{e}.")),
        },
    }
}

pub fn load() -> Settings {
    load_path(&path())
}

/// The settings file as it is on disk, or nothing when it can't be read.
/// A caller that skips its save on `None` can never write the defaults over a
/// file that failed to read.
pub fn load_saved() -> Option<Settings> {
    let text = std::fs::read_to_string(path()).ok()?;
    parse_file(&text).ok()
}

fn refuse_newer(s: &Settings) -> Result<(), String> {
    if s.version > SETTINGS_VERSION {
        Err(format!("Those settings are version {}, made by a newer Etcher. Update Etcher to save them.", s.version))
    } else {
        Ok(())
    }
}

pub fn save(s: &Settings) -> Result<(), String> {
    refuse_newer(s)?;
    let _ = std::fs::create_dir_all(dir());
    let body = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    let p = path();
    // Never be the thing that destroys a file this build cannot read: a
    // newer Etcher's settings on disk are refused outright, and an
    // unparseable file is kept as a copy before it is replaced.
    if let Ok(bytes) = std::fs::read(&p) {
        if bytes.len() > MAX_SETTINGS_BYTES {
            if let Some(aside) = copy_aside_once(&p) {
                note_broken_aside(aside);
            }
        } else { match String::from_utf8(bytes) {
            Ok(old_text) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&old_text) {
                    if let Some(n) = newer_version(&v) {
                        return Err(format!(
                            "The settings file on disk is version {n}, made by a newer Etcher; update Etcher instead of overwriting it."
                        ));
                    }
                }
                if parse_file(&old_text).is_err() {
                    if let Some(aside) = copy_aside_once(&p) {
                        note_broken_aside(aside);
                    }
                }
            }
            Err(_) => {
                if let Some(aside) = copy_aside_once(&p) {
                    note_broken_aside(aside);
                }
            }
        } }
    }
    let tmp = p.with_extension("json.tmp");
    {
        let mut f = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    if let Err(e) = std::fs::rename(&tmp, &p) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    // Best effort: make the rename itself survive a power cut.
    if let Ok(d) = std::fs::File::open(dir()) {
        let _ = d.sync_all();
    }
    Ok(())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_NAME: PCWSTR = w!("Etcher");


/// Start with Windows: a per-user Run entry that opens the app in the tray.
pub fn set_autostart(on: bool) -> Result<(), String> {
    unsafe {
        if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let cmd = wide(&format!("\"{}\" --hidden", exe.display()));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_NAME,
                REG_SZ.0,
                Some(cmd.as_ptr() as *const _),
                (cmd.len() * 2) as u32,
            )
            .ok()
            .map_err(|e| e.to_string())
        } else {
            let r = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME);
            if r.is_ok() || r.0 == 2 {
                Ok(())
            } else {
                Err(r.to_hresult().message())
            }
        }
    }
}

pub fn autostart_enabled() -> bool {
    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_NAME,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut len),
        )
        .is_ok()
    }
}

/// Windows' own app theme: true when apps are set to light.
pub fn system_light() -> bool {
    let mut v: u32 = 0;
    let mut len = 4u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut _),
            Some(&mut len),
        )
        .is_ok()
            && v == 1
    }
}

#[cfg(test)]
mod tests {
    use super::{from_value_strict, load_path, parse_file, plugin_folders, refuse_newer, Settings, WindowRect, SETTINGS_VERSION};
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("etcher-plugfolders-{}-{}", std::process::id(), name));
        let _ = std::fs::create_dir_all(&p);
        p
    }

    #[test]
    fn plugin_folder_defaults_match_today() {
        let a = tmp("a");
        let b = tmp("b");
        let missing = tmp("gone").join("nope");
        let s = Settings::default();
        assert!(s.vst3_system_folders && !s.vst3_custom_on && !s.vst2_custom_on);
        // Defaults: only the standard folders, in their own order, missing ones skipped.
        assert_eq!(s.vst3_folders(vec![a.clone(), missing.clone(), b.clone()]), vec![a.clone(), b.clone()]);
        assert_eq!(s.vst2_folders(vec![a.clone(), missing, b.clone()]), vec![a, b]);
    }

    #[test]
    fn plugin_folder_custom_on_off_and_system_off() {
        let sys = tmp("sys");
        let cus = tmp("cus");
        let c = cus.to_string_lossy().to_string();
        // Custom off: the path is ignored.
        assert_eq!(plugin_folders(vec![sys.clone()], true, false, &c), vec![sys.clone()]);
        // Custom on: added after the standard ones.
        assert_eq!(plugin_folders(vec![sys.clone()], true, true, &c), vec![sys.clone(), cus.clone()]);
        // Standard folders off: only the custom one.
        assert_eq!(plugin_folders(vec![sys.clone()], false, true, &c), vec![cus.clone()]);
        // Both off: nothing.
        assert!(plugin_folders(vec![sys.clone()], false, false, &c).is_empty());
        // Custom on but empty or blank: nothing added.
        assert_eq!(plugin_folders(vec![sys.clone()], true, true, "  "), vec![sys]);
    }

    #[test]
    fn plugin_folder_duplicates_and_missing_are_dropped() {
        let sys = tmp("dup");
        let upper = sys.to_string_lossy().to_uppercase();
        let slash = format!("{}\\", sys.to_string_lossy());
        // The custom folder is the same as a standard one (other case, trailing slash): once.
        assert_eq!(plugin_folders(vec![sys.clone()], true, true, &upper).len(), 1);
        assert_eq!(plugin_folders(vec![sys.clone()], true, true, &slash).len(), 1);
        // The same standard folder listed twice: once.
        assert_eq!(plugin_folders(vec![sys.clone(), sys.clone()], true, false, "").len(), 1);
        // A custom folder that does not exist is ignored.
        let gone = tmp("dup").join("not-there");
        assert_eq!(plugin_folders(vec![sys.clone()], true, true, &gone.to_string_lossy()), vec![sys]);
    }

    #[test]
    fn custom_folders_feed_the_plugin_finders() {
        let root = tmp("finders");
        let v3 = root.join("v3");
        let v2 = root.join("v2");
        let _ = std::fs::create_dir_all(v3.join("deep"));
        let _ = std::fs::create_dir_all(&v2);
        std::fs::write(v3.join("deep").join("Mine.vst3"), b"x").unwrap();
        std::fs::write(v2.join("Old.dll"), b"x").unwrap();
        let mut s = Settings::default();
        s.vst3_custom_on = true;
        s.vst3_custom_dir = v3.to_string_lossy().to_string();
        s.vst2_custom_on = true;
        s.vst2_custom_dir = v2.to_string_lossy().to_string();
        // With the standard folders left out of the list, only the custom ones are looked in.
        s.vst3_system_folders = false;
        let f3: Vec<PathBuf> = s.vst3_folders(vec![]).iter().flat_map(|r| crate::vst3::scan::find_plugins(r)).collect();
        let f2: Vec<PathBuf> = s.vst2_folders(vec![]).iter().flat_map(|r| crate::vst2::scan::find_plugins(r)).collect();
        assert_eq!(f3, vec![v3.join("deep").join("Mine.vst3")]);
        assert_eq!(f2, vec![v2.join("Old.dll")]);
        // Switched off, the same folders find nothing.
        s.vst3_custom_on = false;
        s.vst2_custom_on = false;
        assert!(s.vst3_folders(vec![]).is_empty() && s.vst2_folders(vec![]).is_empty());
    }

    #[test]
    fn old_settings_files_load_with_plugin_defaults() {
        let s: Settings = serde_json::from_str(r#"{"mode":"dark","latency_ms":12}"#).unwrap();
        let s = s.sanitize();
        assert!(s.vst3_system_folders);
        assert!(!s.streamer_mode);
        assert!(!s.vst3_custom_on && !s.vst2_custom_on);
        assert!(s.vst3_custom_dir.is_empty() && s.vst2_custom_dir.is_empty());
        let s: Settings = serde_json::from_str(r#"{"vst3_custom_on":true,"vst3_custom_dir":"  \"D:\\Plugs\"  ","vst2_custom_dir":"a\u0007b"}"#).unwrap();
        let s = s.sanitize();
        assert!(s.vst3_custom_on);
        assert_eq!(s.vst3_custom_dir, "D:\\Plugs");
        assert!(s.vst2_custom_dir.is_empty());
    }

    #[test]
    fn partial_and_bad_files_still_load() {
        let s: Settings = serde_json::from_str(r#"{"mode":"neon","tint":9,"scale":400,"zoom":5,"dark_theme":"x y"}"#).unwrap();
        let s = s.sanitize();
        assert_eq!(s.mode, "dark");
        assert_eq!(s.tint, 1.0);
        assert_eq!(s.scale, 130);
        assert_eq!(s.zoom, 50);
        assert_eq!(s.dark_theme, "mocha");
        assert!(s.close_to_tray);
        assert_eq!(s.titlebar, "native");
        assert!(s.parallel_mix);
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.sanitize().zoom, 100);
    }

    #[test]
    fn autosave_is_off_unless_turned_on_and_survives_a_round_trip() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert!(!s.autosave && !s.exclusive_mode, "changes wait for Save by default, like Live");
        let s: Settings = serde_json::from_str(r#"{"autosave":true,"exclusive_mode":true}"#).unwrap();
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s.sanitize()).unwrap()).unwrap();
        assert!(back.autosave && back.exclusive_mode);
    }

    #[test]
    fn streamer_mode_stays_off_until_asked_and_round_trips() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert!(!s.streamer_mode);
        let s: Settings = serde_json::from_str(r#"{"streamer_mode":true}"#).unwrap();
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(back.streamer_mode);
    }

    #[test]
    fn pdc_defaults_off_and_survives_a_round_trip() {
        assert!(!Settings::default().pdc_on, "delay compensation is opt-in");
        let s: Settings = serde_json::from_str(r#"{"mode":"dark"}"#).unwrap();
        assert!(!s.sanitize().pdc_on, "old files without the field load with it off");
        let s: Settings = serde_json::from_str(r#"{"pdc_on":true}"#).unwrap();
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s.sanitize()).unwrap()).unwrap();
        assert!(back.pdc_on, "switching it on survives a round trip");
    }

    #[test]
    fn cue_device_defaults_off_and_survives_sanitize() {
        assert!(Settings::default().cue_device.is_empty(), "cue is off by default");
        let s: Settings = serde_json::from_str(r#"{"mode":"dark"}"#).unwrap();
        assert!(s.sanitize().cue_device.is_empty(), "old files without the field load with cue off");
        let s: Settings = serde_json::from_str(r#"{"cue_device":"  \"CuePhones\"  "}"#).unwrap();
        assert_eq!(s.sanitize().cue_device, "CuePhones", "spaces and quotes are stripped");
        let s: Settings = serde_json::from_str(r#"{"cue_device":"default"}"#).unwrap();
        assert_eq!(s.sanitize().cue_device, "default", "the Windows default device is a legal cue");
        let mut s = Settings::default();
        s.cue_device = "x".repeat(161);
        assert!(s.sanitize().cue_device.is_empty(), "an overlong name clears");
        let mut s = Settings::default();
        s.cue_device = "a\u{7}b".into();
        assert!(s.sanitize().cue_device.is_empty(), "a name with control characters clears");
    }

    #[test]
    fn custom_look_values_are_kept_or_cleaned() {
        let s: Settings = serde_json::from_str(r##"{"accent":"#A1B2C3","accent2":"#zzz","radius":"custom","radius_px":99,"font":"custom","font_name":"Inter<script>","latency_ms":1}"##).unwrap();
        let s = s.sanitize();
        assert_eq!(s.accent, "#a1b2c3");
        assert_eq!(s.accent2, "theme");
        assert_eq!(s.radius_px, 28);
        assert_eq!(s.font_name, "Interscript");
        assert_eq!(s.latency_ms, 3);
        let s: Settings = serde_json::from_str(r#"{"font":"custom","font_name":""}"#).unwrap();
        assert_eq!(s.sanitize().font, "mono");
    }

    #[test]
    fn timing_and_list_settings_default_clamp_and_round_trip() {
        // Old files without the fields load with today's hard-coded values.
        let s: Settings = serde_json::from_str("{}").unwrap();
        let s = s.sanitize();
        assert_eq!(s.page_tick_ms, 150);
        assert_eq!(s.sets_poll_ms, 3000);
        assert_eq!(s.clip_poll_ms, 800);
        assert_eq!(s.undo_depth, 100);
        assert_eq!(s.plugin_cap, 200);
        assert_eq!(s.beat_repeat_history_ms, 2500);
        assert_eq!(s.looper_max_ms, 20000);
        assert_eq!(s.tempo_bpm, 120);
        // Out-of-range values come back to the nearest allowed edge.
        let s: Settings = serde_json::from_str(r#"{"page_tick_ms":1,"sets_poll_ms":999999,"clip_poll_ms":0,"undo_depth":0,"plugin_cap":999999,"beat_repeat_history_ms":10,"looper_max_ms":999999,"tempo_bpm":999999}"#).unwrap();
        let s = s.sanitize();
        assert_eq!(s.page_tick_ms, 50);
        assert_eq!(s.sets_poll_ms, 30000);
        assert_eq!(s.clip_poll_ms, 200);
        assert_eq!(s.undo_depth, 1);
        assert_eq!(s.plugin_cap, 2000);
        assert_eq!(s.beat_repeat_history_ms, 1000);
        assert_eq!(s.looper_max_ms, 120000);
        assert_eq!(s.tempo_bpm, 300);
        let s: Settings = serde_json::from_str(r#"{"tempo_bpm":1}"#).unwrap();
        assert_eq!(s.sanitize().tempo_bpm, 30);
        // In-range choices survive a round trip.
        let s: Settings = serde_json::from_str(r#"{"page_tick_ms":400,"sets_poll_ms":5000,"clip_poll_ms":250,"undo_depth":250,"plugin_cap":500,"beat_repeat_history_ms":4000,"looper_max_ms":45000,"tempo_bpm":90}"#).unwrap();
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s.sanitize()).unwrap()).unwrap();
        assert_eq!(back.page_tick_ms, 400);
        assert_eq!(back.sets_poll_ms, 5000);
        assert_eq!(back.clip_poll_ms, 250);
        assert_eq!(back.undo_depth, 250);
        assert_eq!(back.plugin_cap, 500);
        assert_eq!(back.beat_repeat_history_ms, 4000);
        assert_eq!(back.looper_max_ms, 45000);
        assert_eq!(back.tempo_bpm, 90);
    }

    #[test]
    fn defaults_are_a_fixed_point_and_every_field_round_trips() {
        let d = Settings::default();
        assert_eq!(d.sanitize(), Settings::default(), "sanitize must not move any default");
        // Every field named, so a field added later fails to compile here
        // until it is covered by the round trip.
        let s = Settings {
            plugin_sleep_s: 45,
            plugin_unload_off: true,
            version: SETTINGS_VERSION,
            mode: "light".into(),
            dark_theme: "dracula".into(),
            light_theme: "dawn".into(),
            accent: "sky".into(),
            accent2: "#112233".into(),
            material: "solid".into(),
            tint: 0.5,
            titlebar: "custom".into(),
            radius: "round".into(),
            font: "sans".into(),
            scale: 110,
            zoom: 125,
            density: "compact".into(),
            reduce_motion: true,
            radius_px: 7,
            font_name: String::new(),
            latency_ms: 10,
            asio_device: "StageBox ASIO".into(),
            asio_sample_rate: 96_000,
            cue_device: "CuePhones".into(),
            parallel_mix: false,
            pdc_on: true,
            autosave: false,
            exclusive_mode: true,
            close_to_tray: false,
            minimize_to_tray: true,
            start_hidden: true,
            start_with_windows: true,
            start_routing: true,
            vst3_system_folders: false,
            vst3_custom_on: true,
            vst3_custom_dir: "D:\\Plugs3".into(),
            vst2_custom_on: true,
            vst2_custom_dir: "D:\\Plugs2".into(),
            solo_exclusive: true,
            toast_len: "long".into(),
            meter_hold: "always".into(),
            meter_fall: "fast".into(),
            page_tick_ms: 200,
            sets_poll_ms: 5000,
            clip_poll_ms: 1000,
            undo_depth: 42,
            plugin_cap: 321,
            beat_repeat_history_ms: 4000,
            looper_max_ms: 45000,
            tempo_bpm: 90,
            streamer_mode: true,
            window: Some(WindowRect { x: 24, y: 36, w: 1280, h: 800, maximized: false }),
        };
        let s = s.sanitize();
        assert_eq!(s.zoom, 125);
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.sanitize(), s, "every field survives save and load unchanged");
    }

    #[test]
    fn unknown_keys_warn_on_disk_but_are_refused_from_the_page() {
        // On disk a typo'd key is dropped with a warning; the rest survives.
        let s = parse_file(r#"{"mode":"light","zooom":150,"side_w":240}"#).unwrap();
        assert_eq!(s.mode, "light");
        assert_eq!(s.zoom, 100, "the typo'd key did not land anywhere");
        // From the page the same object is refused outright.
        let e = from_value_strict(serde_json::json!({"mode": "light", "bogus": 1})).unwrap_err();
        assert!(e.contains("bogus"), "the refusal names the key: {e}");
        assert!(serde_json::from_str::<Settings>(r#"{"bogus":1}"#).is_err(), "plain deserialization refuses unknown keys too");
        let s = from_value_strict(serde_json::json!({"mode": "light"})).unwrap();
        assert_eq!(s.mode, "light");
        assert_eq!(s.version, SETTINGS_VERSION, "a missing version reads as this build's version");
    }

    #[test]
    fn newer_settings_version_is_refused_everywhere() {
        let e = parse_file(r#"{"version":99,"mode":"light"}"#).unwrap_err();
        assert!(e.contains("newer Etcher"), "{e}");
        let e = from_value_strict(serde_json::json!({"version": 99})).unwrap_err();
        assert!(e.contains("newer Etcher"), "{e}");
        assert!(refuse_newer(&Settings::default()).is_ok());
        let mut s = Settings::default();
        s.version = SETTINGS_VERSION + 1;
        assert!(refuse_newer(&s).unwrap_err().contains("newer Etcher"));
        let mut s = Settings::default();
        s.version = 0;
        assert_eq!(s.sanitize().version, SETTINGS_VERSION, "version 0 reads as this build's version");
        assert_eq!(parse_file("{}").unwrap().version, SETTINGS_VERSION, "old files without a version load as version 1");
    }

    #[test]
    fn one_bad_field_salvages_the_rest_and_keeps_a_copy() {
        let root = tmp("broken-settings");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let p = root.join("settings.json");
        std::fs::write(&p, r#"{"zoom":"big","mode":"light","tempo_bpm":90,"window":{"x":1,"y":2,"w":900,"h":"tall","maximized":false}}"#).unwrap();
        let s = load_path(&p);
        assert_eq!(s.mode, "light", "readable preferences survive a bad sibling field");
        assert_eq!(s.tempo_bpm, 90);
        assert_eq!(s.zoom, 100, "only the mistyped field falls back");
        assert!(s.window.is_none(), "a window rect with a bad field is dropped whole");
        // A copy of the file as it was is kept beside it, word for word, and
        // the original stays in place holding the same text.
        assert_eq!(std::fs::read_to_string(&p).unwrap(), r#"{"zoom":"big","mode":"light","tempo_bpm":90,"window":{"x":1,"y":2,"w":900,"h":"tall","maximized":false}}"#);
        let asides: Vec<PathBuf> = std::fs::read_dir(&root).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|x| x.file_name().unwrap().to_string_lossy().contains(".broken-")).collect();
        assert_eq!(asides.len(), 1, "exactly one kept copy: {asides:?}");
        assert_eq!(std::fs::read_to_string(&asides[0]).unwrap(), std::fs::read_to_string(&p).unwrap());
        // Loading again (the plug-in scans call load repeatedly) salvages
        // the same way and does not pile up kept copies.
        let s = load_path(&p);
        assert_eq!((s.mode.as_str(), s.zoom, s.tempo_bpm), ("light", 100, 90));
        let asides: Vec<PathBuf> = std::fs::read_dir(&root).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|x| x.file_name().unwrap().to_string_lossy().contains(".broken-")).collect();
        assert_eq!(asides.len(), 1, "the kept copy is made once per run");
    }

    #[test]
    fn truncated_settings_file_is_kept_aside_and_defaults_used() {
        let root = tmp("truncated-settings");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let p = root.join("settings.json");
        std::fs::write(&p, r#"{"zoom":150,"mode":"li"#).unwrap();
        let s = load_path(&p);
        assert_eq!((s.zoom, s.mode.as_str()), (100, "dark"), "nothing readable: the usual settings");
        assert!(!p.exists(), "the broken file was moved, so a later save cannot overwrite it");
        let aside = std::fs::read_dir(&root).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).find(|x| x.file_name().unwrap().to_string_lossy().contains(".broken-")).expect("a kept-aside copy");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), r#"{"zoom":150,"mode":"li"#, "the owner's file is kept word for word");
    }

    #[test]
    fn oversized_settings_file_is_kept_aside_not_read() {
        let root = tmp("oversized-settings");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let p = root.join("settings.json");
        std::fs::write(&p, format!("{{\"mode\":\"light\",\"pad\":\"{}\"}}", "x".repeat(1_048_577))).unwrap();
        let s = load_path(&p);
        assert_eq!(s.mode, "dark", "an oversized file is never read as settings");
        assert!(!p.exists(), "the oversized file was moved aside");
        assert!(std::fs::read_dir(&root).unwrap().filter_map(|e| e.ok()).any(|e| e.path().file_name().unwrap().to_string_lossy().contains(".broken-")), "a kept-aside copy exists");
    }

    #[test]
    fn settings_file_with_unknown_keys_loads_in_place() {
        let root = tmp("unknown-settings");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let p = root.join("settings.json");
        std::fs::write(&p, r#"{"mode":"light","bogus":1,"side_collapsed":true}"#).unwrap();
        let s = load_path(&p);
        assert_eq!(s.mode, "light", "known preferences survive an unknown key");
        assert!(p.exists(), "the file stays put: an unknown key is not corruption");
    }

    #[test]
    fn asio_window_and_theme_names_are_sanitized() {
        let mut s = Settings::default();
        s.asio_device = "  \"StageBox\"  ".into();
        assert_eq!(s.sanitize().asio_device, "StageBox", "spaces and quotes are stripped");
        let mut s = Settings::default();
        s.asio_device = "x".repeat(161);
        assert!(s.sanitize().asio_device.is_empty(), "an overlong ASIO name clears");
        let mut s = Settings::default();
        s.asio_device = "a\u{7}b".into();
        assert!(s.sanitize().asio_device.is_empty(), "control characters clear");
        // The wanted ASIO rate: 0 (the driver's own) or a known rate.
        assert_eq!(Settings::default().asio_sample_rate, 0, "0 asks for the driver's own rate");
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.sanitize().asio_sample_rate, 0, "old files without the field load with 0");
        let mut s = Settings::default();
        s.asio_sample_rate = 48_000;
        assert_eq!(s.sanitize().asio_sample_rate, 48_000, "a known rate is kept");
        let mut s = Settings::default();
        s.asio_sample_rate = 12_345;
        assert_eq!(s.sanitize().asio_sample_rate, 0, "an unknown rate falls back to the driver's own");
        let mut s = Settings::default();
        s.window = Some(WindowRect { x: 0, y: 0, w: 100000, h: 12, maximized: false });
        let w = s.sanitize().window.unwrap();
        assert_eq!((w.w, w.h), (16384, 400), "window size is clamped to sane bounds");
        let s: Settings = serde_json::from_str(r#"{"dark_theme":"banana","light_theme":"mocha","accent":"banana","accent2":"sky"}"#).unwrap();
        let s = s.sanitize();
        assert_eq!(s.dark_theme, "mocha", "an unknown dark theme falls back");
        assert_eq!(s.light_theme, "latte", "a dark theme in the light slot falls back");
        assert_eq!(s.accent, "theme", "an unknown accent falls back");
        assert_eq!(s.accent2, "sky", "a known accent is kept");
        // Only glass and solid can be chosen any more.
        let s: Settings = serde_json::from_str(r#"{"material":"mica"}"#).unwrap();
        assert_eq!(s.sanitize().material, "acrylic", "mica reads as glass");
        let s: Settings = serde_json::from_str(r#"{"material":"tabbed"}"#).unwrap();
        assert_eq!(s.sanitize().material, "acrylic", "tabbed reads as glass");
        let s: Settings = serde_json::from_str(r#"{"material":"solid"}"#).unwrap();
        assert_eq!(s.sanitize().material, "solid", "solid is kept");
    }
}
