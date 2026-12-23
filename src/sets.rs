//! Sets, the way Ableton does them: save the whole setup as a set file, open
//! one, start a new set from a default. A set file is also what you give a
//! friend, so Save As is the export and Open is the import.
//!
//! A set file (`.etcher`) is one self-contained JSON file: the mixer session
//! (tracks, returns, sends, master) and a copy of every effects chain that
//! session uses, plugin settings included. MIDI buttons are left out unless
//! asked for ("midi": true), so a friend's set never wipes your Stream Deck.
//! Devices a PC doesn't have are not checked: the mixer shows them as not
//! found and carries on.
//!
//! The work is written against `Host`, so tests run on temp folders and the
//! app plugs in its live session and effects.

use crate::fx::{ChainCfg, FxFile};
use crate::session::{self, Master, Session};
use crate::settings;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub type Fail = (u16, String);
pub type Out = Result<Value, Fail>;

pub const SET_EXT: &str = "etcher";
const SET_FORMAT: &str = "etcher-set";
const VERSION: u32 = 1;
const KEEP_BACKUPS: usize = 20;
const RECENT_MAX: usize = 30;
const MAX_FILE: u64 = 256 * 1024 * 1024;

/// The message (and, in the reply, `"need":"name"`) for a save with nowhere to go.
pub const NEED_NAME: &str = "Give the set a name first.";

fn bad(m: impl Into<String>) -> Fail {
    (400, m.into())
}

fn conflict(m: impl Into<String>) -> Fail {
    (409, m.into())
}

/// One set changes the whole setup at a time.
static BUSY: Mutex<()> = Mutex::new(());

// ------------------------------------------------------------------ places

#[derive(Clone, Debug)]
pub struct Dirs {
    /// Where the app keeps its own files (set-state, default set, backups).
    pub settings: PathBuf,
    /// Where sets are saved by default.
    pub sets: PathBuf,
    /// The live session file and effects file, saved aside before a set loads.
    pub session_file: PathBuf,
    pub effects_file: PathBuf,
    pub midi_file: PathBuf,
}

impl Dirs {
    pub fn live() -> Dirs {
        Dirs { settings: settings::dir(), sets: sets_dir(), session_file: session::path(), effects_file: settings::effects_path(), midi_file: crate::midi::path() }
    }

    pub fn default_set(&self) -> PathBuf {
        self.settings.join("default-set.etcher")
    }

    fn state_file(&self) -> PathBuf {
        self.settings.join("set-state.json")
    }

    fn backups(&self) -> PathBuf {
        self.settings.join("set-backups")
    }
}

/// Documents\Etcher\Sets, or ETCHER_SETS when set (used for silent tests).
pub fn sets_dir() -> PathBuf {
    if let Ok(p) = std::env::var("ETCHER_SETS") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    documents().join("Etcher").join("Sets")
}

/// The user's Documents folder, following a OneDrive move if there is one.
fn documents() -> PathBuf {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ};
    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders"),
            w!("Personal"),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut len),
        )
        .is_ok()
    };
    if ok {
        let n = (len as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..n]);
        let s = s.trim_end_matches('\0').trim();
        if !s.is_empty() {
            return PathBuf::from(s);
        }
    }
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("Documents")
}

// -------------------------------------------------------------------- host

/// What a set needs from the running app.
pub trait Host {
    fn dirs(&self) -> Dirs;
    fn session(&self) -> Session;
    fn fx(&self) -> FxFile;
    fn prepare_save(&self) -> Result<(), String> {
        Ok(())
    }
    /// Put the chains into the effects library (same name replaces), then make
    /// the session the live one.
    fn apply(&self, session: Session, chains: Vec<ChainCfg>) -> Result<(), String>;
    /// The MIDI button list, if there is one.
    fn midi(&self) -> Option<Value>;
    fn set_midi(&self, v: Value) -> Result<(), String>;
    /// A whole set was just put in place: write the live session through, so
    /// nothing shows as waiting to save when auto-save is off.
    fn settle(&self) -> Result<(), String> {
        Ok(())
    }
}

impl Host for crate::serve::App {
    fn dirs(&self) -> Dirs {
        Dirs::live()
    }

    fn session(&self) -> Session {
        crate::serve::App::session(self)
    }

    fn fx(&self) -> FxFile {
        self.bank().snapshot()
    }

    fn prepare_save(&self) -> Result<(), String> {
        crate::vst3::live::capture_open_editors(self.bank())
    }

    fn apply(&self, session: Session, chains: Vec<ChainCfg>) -> Result<(), String> {
        if !chains.is_empty() {
            self.bank().replace(|f| {
                merge_chains(f, chains);
                Ok(())
            })?;
        }
        self.edit(|cur| {
            *cur = session;
            Ok(())
        })
        .map_err(|(_, e)| e)?;
        // The clip player keeps its own slots, so it must hear about the new set.
        self.sync_clips();
        Ok(())
    }

    fn midi(&self) -> Option<Value> {
        crate::midi::load().and_then(|c| serde_json::to_value(c).ok())
    }

    fn set_midi(&self, v: Value) -> Result<(), String> {
        let cfg: crate::midi::MidiCfg = serde_json::from_value(v).map_err(|e| e.to_string())?;
        crate::midi::save(&cfg)
    }

    fn settle(&self) -> Result<(), String> {
        self.write_session().map(|_| ())
    }
}

/// Same-name chains (any case) are replaced exactly as given; the rest stay.
pub fn merge_chains(f: &mut FxFile, chains: Vec<ChainCfg>) {
    for c in chains {
        match f.chains.iter().position(|x| x.name.eq_ignore_ascii_case(&c.name)) {
            Some(i) => f.chains[i] = c,
            None => f.chains.push(c),
        }
    }
}

// -------------------------------------------------------------------- files

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SetFile {
    pub format: String,
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub saved: String,
    pub session: Session,
    /// Only the chains the session uses, by name, with plugin settings.
    #[serde(default)]
    pub chains: BTreeMap<String, ChainCfg>,
    /// The MIDI button list, only when saved with "midi": true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi: Option<Value>,
}

/// The library chains a session points at, by their own names.
pub fn used_chains(s: &Session, fx: &FxFile) -> BTreeMap<String, ChainCfg> {
    let names = s
        .tracks
        .iter()
        .map(|t| &t.effects)
        .chain(s.returns.iter().map(|r| &r.effects))
        .chain(std::iter::once(&s.master.effects));
    let mut out = BTreeMap::new();
    for n in names {
        if n.trim().is_empty() {
            continue;
        }
        if let Some(c) = fx.chain(n) {
            out.insert(c.name.clone(), c.clone());
        }
    }
    out
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Changes whenever the session or a chain it uses changes.
pub fn state_hash(s: &Session, fx: &FxFile) -> String {
    let mut body = serde_json::to_string(s).unwrap_or_default();
    body.push('\n');
    body.push_str(&serde_json::to_string(&used_chains(s, fx)).unwrap_or_default());
    format!("{:016x}", fnv(body.as_bytes()))
}

fn local_time() -> windows::Win32::Foundation::SYSTEMTIME {
    unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }
}

fn stamp_iso() -> String {
    let t = local_time();
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

fn stamp_dir() -> String {
    let t = local_time();
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// A file-safe version of a name.
pub fn clean_file_name(s: &str) -> String {
    let c: String = s.chars().map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let c = c.trim().trim_matches('.').trim();
    c.chars().take(80).collect::<String>().trim().to_string()
}

fn with_ext(p: PathBuf, ext: &str) -> PathBuf {
    if p.extension().is_some() {
        p
    } else {
        p.with_extension(ext)
    }
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn write_atomic(path: &Path, body: &str) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("Couldn't make the folder {}: {e}", d.display()))?;
    }
    let tmp = path.with_extension(format!("{}.tmp", path.extension().and_then(|e| e.to_str()).unwrap_or("")));
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut f, body.as_bytes())?;
        f.sync_all() // on the disk before it replaces the old file
    };
    write().map_err(|e| format!("Couldn't write {}: {e}", path.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Couldn't write {}: {e}", path.display())
    })
}

fn read_json(path: &Path, what: &str) -> Result<Value, Fail> {
    let meta = std::fs::metadata(path).map_err(|_| bad(format!("Couldn't find that {what} file.")))?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(bad(format!("That file is not an Etcher {what}.")));
    }
    let raw = std::fs::read_to_string(path).map_err(|_| bad(format!("Couldn't read that {what} file.")))?;
    serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|_| bad(format!("That file is not an Etcher {what}.")))
}

fn check_header(v: &Value, format: &str, what: &str) -> Result<(), Fail> {
    if v.get("format").and_then(Value::as_str) != Some(format) {
        return Err(bad(format!("That file is not an Etcher {what}.")));
    }
    if v.get("version").and_then(Value::as_u64).unwrap_or(0) > VERSION as u64 {
        return Err(bad(format!("That {what} was made by a newer Etcher. Update Etcher to open it.")));
    }
    Ok(())
}

pub fn build_set(name: &str, s: &Session, fx: &FxFile) -> SetFile {
    SetFile {
        format: SET_FORMAT.into(),
        version: VERSION,
        name: name.into(),
        saved: stamp_iso(),
        session: s.clone(),
        chains: used_chains(s, fx),
        midi: None,
    }
}

/// Read and fully check a set file without touching anything.
pub fn read_set(path: &Path) -> Result<SetFile, Fail> {
    let v = read_json(path, "set")?;
    check_header(&v, SET_FORMAT, "set")?;
    let set: SetFile = serde_json::from_value(v).map_err(|_| bad("That set file is damaged."))?;
    set.session.check().map_err(|e| bad(format!("That set can't be opened: {e}")))?;
    FxFile { chains: set.chains.values().cloned().collect(), ..Default::default() }
        .check()
        .map_err(|e| bad(format!("That set can't be opened: {e}")))?;
    Ok(set)
}

// -------------------------------------------------------------------- state

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct State {
    #[serde(default)]
    name: String,
    #[serde(default)]
    path: Option<String>,
    /// state_hash at the last save or open; empty until first looked at.
    #[serde(default)]
    hash: String,
}

fn load_state(d: &Dirs) -> State {
    std::fs::read_to_string(d.state_file()).ok().and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default()
}

fn save_state(d: &Dirs, st: &State) -> Result<(), String> {
    write_atomic(&d.state_file(), &serde_json::to_string_pretty(st).map_err(|e| e.to_string())?)
}

// ------------------------------------------------------------------ backups

/// Copy the live session and effects files into set-backups\<time>\ and keep
/// the newest 20 folders.
pub fn backup(d: &Dirs) -> Result<PathBuf, String> {
    let root = d.backups();
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let base = stamp_dir();
    let mut dir = root.join(&base);
    let mut n = 1;
    while dir.exists() {
        n += 1;
        dir = root.join(format!("{base}-{n}"));
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for (from, to) in [(&d.session_file, "session.json"), (&d.effects_file, "effects.json"), (&d.midi_file, "midi.json")] {
        if from.exists() {
            std::fs::copy(from, dir.join(to)).map_err(|e| e.to_string())?;
        }
    }
    prune(&root, KEEP_BACKUPS);
    Ok(dir)
}

/// Delete all but the newest `keep` backup folders (names sort by time).
pub fn prune(root: &Path, keep: usize) {
    let mut names: Vec<(String, PathBuf)> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    names.sort();
    let drop = names.len().saturating_sub(keep);
    for (_, p) in names.into_iter().take(drop) {
        let _ = std::fs::remove_dir_all(p);
    }
}

/// The backup taken before a set is replaced. With auto-save off the session
/// file is older than the mixer, so the copy is written from the mixer itself.
/// A session file that couldn't be read at start is kept exactly as it was.
fn safety_copy(d: &Dirs, live: &Session) -> Result<(), Fail> {
    let copy = || -> Result<(), String> {
        let dir = backup(d)?;
        if session::held(&d.session_file) {
            return Ok(());
        }
        session::save(&dir.join("session.json"), live)
    };
    copy().map_err(|e| conflict(format!("Couldn't keep a copy of your current setup, so nothing was changed. ({e})")))
}

// --------------------------------------------------------------------- view

fn secs(t: std::time::SystemTime) -> u64 {
    t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn recent(d: &Dirs) -> Vec<Value> {
    let mut found: Vec<(u64, String, PathBuf)> = std::fs::read_dir(&d.sets)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().map(|x| x.eq_ignore_ascii_case(SET_EXT)).unwrap_or(false))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| (m.modified().map(secs).unwrap_or(0), stem(&e.path()), e.path()))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.truncate(RECENT_MAX);
    found.into_iter().map(|(m, name, path)| json!({ "name": name, "path": path.to_string_lossy(), "modified": m })).collect()
}

/// GET /app/sets
pub fn view(h: &impl Host) -> Out {
    let _g = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    Ok(view_now(h))
}

fn view_now(h: &impl Host) -> Value {
    let d = h.dirs();
    let hash = state_hash(&h.session(), &h.fx());
    let mut st = load_state(&d);
    if st.hash.is_empty() {
        // First look: whatever is loaded now counts as the saved state.
        st.hash = hash.clone();
        let _ = save_state(&d, &st);
    }
    let name = if st.name.trim().is_empty() { "Untitled".to_string() } else { st.name.clone() };
    json!({
        "current": { "name": name, "path": st.path, "dirty": st.hash != hash },
        "dir": d.sets.to_string_lossy(),
        "default_exists": d.default_set().is_file(),
        "recent": recent(&d),
    })
}

// ------------------------------------------------------------------ actions

fn set_name_of(b: &Value, key: &str) -> Option<String> {
    b.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// POST /app/sets/save {"path"?,"name"?}
pub fn save(h: &impl Host, b: Value) -> Out {
    let _g = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let d = h.dirs();
    let mut st = load_state(&d);
    let (path, name) = if let Some(p) = set_name_of(&b, "path") {
        let p = with_ext(PathBuf::from(p), SET_EXT);
        let n = stem(&p);
        (p, n)
    } else if let Some(n) = set_name_of(&b, "name") {
        let n = clean_file_name(&n);
        if n.is_empty() {
            return Err(bad("That name can't be used for a file. Try another."));
        }
        (d.sets.join(format!("{n}.{SET_EXT}")), n)
    } else if let Some(p) = st.path.clone().filter(|p| !p.is_empty()) {
        let p = PathBuf::from(p);
        let n = if st.name.trim().is_empty() { stem(&p) } else { st.name.clone() };
        (p, n)
    } else {
        return Err(conflict(NEED_NAME));
    };
    h.prepare_save().map_err(conflict)?;
    let (s, fx) = (h.session(), h.fx());
    let mut set = build_set(&name, &s, &fx);
    if b.get("midi").and_then(Value::as_bool).unwrap_or(false) {
        set.midi = h.midi();
    }
    let body = serde_json::to_string_pretty(&set).map_err(|e| conflict(e.to_string()))? + "\n";
    write_atomic(&path, &body).map_err(conflict)?;
    st = State { name, path: Some(path.to_string_lossy().into_owned()), hash: state_hash(&s, &fx) };
    save_state(&d, &st).map_err(conflict)?;
    crate::applog::info("sets", format!("saved set {}", path.display()));
    Ok(view_now(h))
}

/// POST /app/sets/save_as {"path"}: writes to the place the user picked.
pub fn save_as(h: &impl Host, b: Value) -> Out {
    if set_name_of(&b, "path").is_none() && set_name_of(&b, "name").is_none() {
        return Err(conflict(NEED_NAME));
    }
    save(h, b)
}

/// Replace the session and its chains, attaching a save target only once the
/// replacement is complete. MIDI changes only when the caller asks for it.
fn load_into(h: &impl Host, set: SetFile, mut target: State, midi: bool) -> Result<(), Fail> {
    let d = h.dirs();
    safety_copy(&d, &h.session())?;
    let previous = load_state(&d);
    let before = state_hash(&h.session(), &h.fx());
    // Persist the detachment first. A write failure or restart after any live
    // change must leave Save without a path. A nonempty hash also keeps it dirty.
    let detached = State { hash: "unsaved".into(), ..State::default() };
    save_state(&d, &detached).map_err(|e| conflict(format!("Couldn't protect the current set's save location: {e}")))?;

    let replace = || {
        h.apply(set.session, set.chains.into_values().collect())
            .map_err(|e| format!("Couldn't apply the set: {e}"))?;
        h.settle().map_err(|e| format!("Couldn't write the live session: {e}"))?;
        if let (true, Some(m)) = (midi, set.midi) {
            h.set_midi(m).map_err(|e| format!("Couldn't load the set's MIDI buttons: {e}"))?;
        }
        target.hash = state_hash(&h.session(), &h.fx());
        save_state(&d, &target).map_err(|e| format!("Couldn't update the set's save location: {e}"))
    };
    if let Err(e) = replace() {
        // Apply can save the effects before the mixer edit fails. Compare
        // both before allowing the old file to be overwritten again.
        if before == state_hash(&h.session(), &h.fx()) && save_state(&d, &previous).is_ok() {
            return Err(conflict(e));
        }
        return Err(conflict(format!("{e}. Use Save As to save the current mix.")));
    }
    Ok(())
}

/// POST /app/sets/open {"path"}
pub fn open(h: &impl Host, b: Value) -> Out {
    let _g = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let path = set_name_of(&b, "path").ok_or_else(|| bad("Pick a set file to open."))?;
    let path = PathBuf::from(path);
    let set = read_set(&path)?;
    let name = if set.name.trim().is_empty() { stem(&path) } else { set.name.clone() };
    let target = State { name, path: Some(path.to_string_lossy().into_owned()), ..State::default() };
    load_into(h, set, target, b.get("midi").and_then(Value::as_bool).unwrap_or(false))?;
    crate::applog::info("sets", format!("opened set {}", path.display()));
    Ok(view_now(h))
}

/// The message when Revert has no saved set to go back to.
pub const NOT_SAVED_YET: &str = "This set hasn't been saved yet, so there's no save point to go back to. Save it first.";

/// POST /app/sets/revert: File > Revert to Saved, like Live. Throws away the
/// changes since the last save or open by loading the set file again, mixer
/// and effects both. The setup it replaces goes to set-backups first.
pub fn revert(h: &impl Host) -> Out {
    let _g = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let d = h.dirs();
    let st = load_state(&d);
    let path = st.path.clone().filter(|p| !p.trim().is_empty()).map(PathBuf::from).ok_or_else(|| conflict(NOT_SAVED_YET))?;
    if !path.is_file() {
        return Err(conflict(format!("The saved set file is gone ({}), so there's nothing to go back to.", path.display())));
    }
    let set = read_set(&path)?;
    let name = if st.name.trim().is_empty() { if set.name.trim().is_empty() { stem(&path) } else { set.name.clone() } } else { st.name.clone() };
    let target = State { name, path: Some(path.to_string_lossy().into_owned()), ..State::default() };
    load_into(h, set, target, false)?;
    crate::applog::info("sets", format!("reverted to the saved set {}", path.display()));
    Ok(view_now(h))
}

/// POST /app/sets/new
pub fn new_set(h: &impl Host) -> Out {
    let _g = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let d = h.dirs();
    let from_default = d.default_set().is_file().then(|| read_set(&d.default_set())).and_then(Result::ok);
    let set = match from_default {
        Some(set) => set,
        None => {
            let cur = h.session();
            let blank = Session { master: Master { to: cur.master.to.clone(), ..Master::default() }, ..Session::default() };
            SetFile { format: SET_FORMAT.into(), version: VERSION, name: String::new(), saved: String::new(), session: blank, chains: BTreeMap::new(), midi: None }
        }
    };
    load_into(h, set, State::default(), false)?;
    crate::applog::info("sets", if from_default_exists(&d) { "new set from the default" } else { "new blank set" });
    Ok(view_now(h))
}

fn from_default_exists(d: &Dirs) -> bool {
    d.default_set().is_file()
}

/// First start with no session yet: if there is a default set, begin from it.
/// Works on the files, before the app loads them. Returns true when it did.
pub fn first_start_from_default(d: &Dirs) -> bool {
    if d.session_file.exists() || !d.default_set().is_file() {
        return false;
    }
    let Ok(set) = read_set(&d.default_set()) else { return false };
    let mut fx = std::fs::read_to_string(&d.effects_file)
        .ok()
        .and_then(|r| serde_json::from_str::<FxFile>(&r).ok())
        .unwrap_or_else(crate::fx::seed);
    merge_chains(&mut fx, set.chains.into_values().collect());
    if fx.check().is_err() || crate::fx::save(&d.effects_file, &fx).is_err() || session::save(&d.session_file, &set.session).is_err() {
        return false;
    }
    crate::applog::info("sets", "first start: began from the default set");
    true
}

/// POST /app/sets/default: the current setup becomes what New starts from.
pub fn set_default(h: &impl Host) -> Out {
    let _g = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    h.prepare_save().map_err(conflict)?;
    let d = h.dirs();
    let body = serde_json::to_string_pretty(&build_set("Default", &h.session(), &h.fx())).map_err(|e| conflict(e.to_string()))? + "\n";
    write_atomic(&d.default_set(), &body).map_err(conflict)?;
    crate::applog::info("sets", "saved the current setup as the default set");
    Ok(view_now(h))
}

/// POST /app/sets/default/clear
pub fn clear_default(h: &impl Host) -> Out {
    let _g = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let d = h.dirs();
    match std::fs::remove_file(d.default_set()) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(conflict(format!("Couldn't remove the default set: {e}"))),
    }
    Ok(view_now(h))
}

/// The JSON for an error reply: `{"error"}`, plus `"need":"name"` when a save
/// has nowhere to go.
pub fn error_body(msg: &str) -> Value {
    if msg == NEED_NAME {
        json!({ "error": msg, "need": "name" })
    } else {
        json!({ "error": msg })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx::EffectCfg;
    use std::cell::{Cell, RefCell};

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum LoadFault {
        EditorRead,
        Settle,
        Midi,
        StateWrite,
    }

    struct T {
        dirs: Dirs,
        session: RefCell<Session>,
        fx: RefCell<FxFile>,
        midi: RefCell<Option<Value>>,
        load_fault: Cell<Option<LoadFault>>,
    }

    impl Host for T {
        fn dirs(&self) -> Dirs {
            self.dirs.clone()
        }
        fn session(&self) -> Session {
            self.session.borrow().clone()
        }
        fn fx(&self) -> FxFile {
            self.fx.borrow().clone()
        }
        fn prepare_save(&self) -> Result<(), String> {
            if self.load_fault.get() == Some(LoadFault::EditorRead) {
                return Err("Couldn't read the plug-in".into());
            }
            Ok(())
        }
        fn apply(&self, s: Session, chains: Vec<ChainCfg>) -> Result<(), String> {
            if !chains.is_empty() {
                let mut fx = self.fx.borrow().clone();
                merge_chains(&mut fx, chains);
                fx.check()?;
                crate::fx::save(&self.dirs.effects_file, &fx)?;
                *self.fx.borrow_mut() = fx;
            }
            session::save(&self.dirs.session_file, &s)?;
            *self.session.borrow_mut() = s;
            Ok(())
        }
        fn midi(&self) -> Option<Value> {
            self.midi.borrow().clone()
        }
        fn set_midi(&self, v: Value) -> Result<(), String> {
            if self.load_fault.get() == Some(LoadFault::Midi) {
                return Err("blocked MIDI write".into());
            }
            *self.midi.borrow_mut() = Some(v);
            Ok(())
        }
        fn settle(&self) -> Result<(), String> {
            match self.load_fault.get() {
                Some(LoadFault::Settle) => Err("blocked session write".into()),
                Some(LoadFault::StateWrite) => {
                    std::fs::create_dir(self.dirs.state_file().with_extension("json.tmp")).map_err(|e| e.to_string())
                }
                _ => Ok(()),
            }
        }
    }

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("etcher-sets-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn chain(name: &str, mix: f32) -> ChainCfg {
        ChainCfg { name: name.into(), about: String::new(), effects: vec![EffectCfg::new("reverb", true, "", &[("mix", mix)])] }
    }

    fn plugin_chain(name: &str) -> ChainCfg {
        let mut e = EffectCfg::default();
        e.kind = "plugin".into();
        e.on = true;
        e.uid = "ED57BD725C60467EA64DD2F400758B6F".into();
        e.name = "Pro-Q 4".into();
        e.state = "AAEC".into();
        ChainCfg { name: name.into(), about: String::new(), effects: vec![e] }
    }

    fn session_with(effects: &str, to: &str) -> Session {
        serde_json::from_value(json!({
            "tracks": [{ "id": "t1", "name": "Mic", "effects": effects }],
            "returns": [],
            "master": { "to": to }
        }))
        .unwrap()
    }

    fn host(tag: &str) -> (T, PathBuf) {
        let root = tmp(tag);
        let dirs = Dirs {
            settings: root.join("app"),
            sets: root.join("docs").join("Sets"),
            session_file: root.join("app").join("session.json"),
            effects_file: root.join("app").join("effects.json"),
            midi_file: root.join("app").join("midi.json"),
        };
        std::fs::create_dir_all(&dirs.settings).unwrap();
        let fx = FxFile { chains: vec![plugin_chain("Voice"), chain("Spare", 10.0)], ..Default::default() };
        let s = session_with("Voice", "Speakers");
        crate::fx::save(&dirs.effects_file, &fx).unwrap();
        session::save(&dirs.session_file, &s).unwrap();
        (T { dirs, session: RefCell::new(s), fx: RefCell::new(fx), midi: RefCell::new(None), load_fault: Cell::new(None) }, root)
    }

    #[test]
    fn a_failed_editor_read_preserves_the_last_saved_file() {
        let (h, root) = host("editor_read");
        save(&h, json!({ "name": "Original" })).unwrap();
        let path = load_state(&h.dirs).path.unwrap();
        let before = std::fs::read(&path).unwrap();
        h.session.borrow_mut().tracks[0].name = "Changed".into();
        h.load_fault.set(Some(LoadFault::EditorRead));
        assert!(save(&h, json!({})).is_err());
        assert!(set_default(&h).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        h.load_fault.set(None);
        save(&h, json!({})).unwrap();
        assert_ne!(std::fs::read(&path).unwrap(), before);
        done(root);
    }

    fn done(root: PathBuf) {
        let _ = std::fs::remove_dir_all(root);
    }

    fn replacement_files(h: &T) -> (PathBuf, PathBuf) {
        save(h, json!({ "name": "Original" })).unwrap();
        let original = h.dirs.sets.join("Original.etcher");
        let replacement = h.dirs.sets.join("Replacement.etcher");
        let fx = FxFile { chains: vec![chain("Voice", 30.0)], ..Default::default() };
        let mut set = build_set("Replacement", &session_with("Voice", "Headphones"), &fx);
        set.midi = Some(json!({ "port": "Other", "map": [] }));
        write_atomic(&replacement, &serde_json::to_string(&set).unwrap()).unwrap();
        (original, replacement)
    }

    fn assert_detached(h: &T, original: &Path, original_bytes: &[u8], error: Fail) {
        assert_eq!(error.0, 409);
        assert!(error.1.contains("Use Save As"), "{error:?}");
        let current = &view(h).unwrap()["current"];
        assert_eq!(current["path"], Value::Null);
        assert_eq!(current["dirty"], true);
        assert_eq!(save(h, json!({})).unwrap_err().1, NEED_NAME);
        assert_eq!(std::fs::read(original).unwrap().as_slice(), original_bytes);
    }

    #[test]
    fn failures_before_live_changes_keep_the_previous_save_target() {
        let (h, root) = host("load-before-change");
        let (original, replacement) = replacement_files(&h);
        h.session.borrow_mut().master.volume = 0.5;
        let mix = state_hash(&h.session(), &h.fx());
        for blocked in [&h.dirs.state_file(), &h.dirs.effects_file] {
            let tmp = blocked.with_extension("json.tmp");
            std::fs::create_dir(&tmp).unwrap();
            let error = open(&h, json!({ "path": replacement })).unwrap_err();
            assert_eq!(error.0, 409);
            assert!(!error.1.contains("Use Save As"), "{error:?}");
            assert_eq!(state_hash(&h.session(), &h.fx()), mix);
            let current = &view(&h).unwrap()["current"];
            assert_eq!(current["path"], original.to_string_lossy().as_ref());
            assert_eq!(current["dirty"], true);
            std::fs::remove_dir(tmp).unwrap();
        }
        assert_eq!(save(&h, json!({})).unwrap()["current"]["path"], original.to_string_lossy().as_ref());
        done(root);
    }

    #[test]
    fn a_failed_mixer_edit_after_an_effects_change_detaches_the_target() {
        let (h, root) = host("load-partial-apply");
        let (original, replacement) = replacement_files(&h);
        let original_bytes = std::fs::read(&original).unwrap();
        std::fs::create_dir(h.dirs.session_file.with_extension("json.tmp")).unwrap();
        let error = open(&h, json!({ "path": replacement })).unwrap_err();
        assert_eq!(h.session(), session_with("Voice", "Speakers"));
        assert_eq!(h.fx().chain("Voice").unwrap().effects[0].params["mix"], 30.0);
        assert_detached(&h, &original, &original_bytes, error);
        done(root);
    }

    #[test]
    fn failures_after_applying_a_set_leave_the_mix_available_for_save_as() {
        for (tag, fault) in [("settle", LoadFault::Settle), ("midi", LoadFault::Midi), ("state", LoadFault::StateWrite)] {
            let (h, root) = host(&format!("load-failed-{tag}"));
            let (original, replacement) = replacement_files(&h);
            let original_bytes = std::fs::read(&original).unwrap();
            h.load_fault.set(Some(fault));
            let error = if fault == LoadFault::StateWrite {
                let error = new_set(&h).unwrap_err();
                assert!(h.session().tracks.is_empty());
                std::fs::remove_dir(h.dirs.state_file().with_extension("json.tmp")).unwrap();
                error
            } else {
                let error = open(&h, json!({ "path": replacement, "midi": true })).unwrap_err();
                assert_eq!(h.session(), session_with("Voice", "Headphones"));
                assert!(h.midi().is_none());
                error
            };
            assert_detached(&h, &original, &original_bytes, error);
            let saved = save_as(&h, json!({ "name": "Recovered" })).unwrap();
            assert_eq!(saved["current"]["name"], "Recovered");
            assert_eq!(saved["current"]["dirty"], false);
            done(root);
        }
    }

    #[test]
    fn revert_goes_back_to_the_last_save_and_clears_dirty() {
        let (h, root) = host("revert");
        save(&h, json!({ "name": "Save point" })).unwrap();
        // Edit the mixer and an effect after the save.
        *h.session.borrow_mut() = session_with("Spare", "Headphones");
        h.fx.borrow_mut().chains[1] = chain("Spare", 90.0);
        assert_eq!(view(&h).unwrap()["current"]["dirty"], true);

        let v = revert(&h).unwrap();
        assert_eq!(v["current"]["dirty"], false);
        assert_eq!(v["current"]["name"], "Save point");
        assert_eq!(h.session(), session_with("Voice", "Speakers"));
        // The effect the saved set uses is back; one it never held is left alone.
        assert_eq!(h.fx().chains[0], plugin_chain("Voice"));
        assert_eq!(h.fx().chains[1].effects[0].params["mix"], 90.0);
        // The thrown-away setup was kept in set-backups first.
        assert_eq!(std::fs::read_dir(h.dirs.backups()).unwrap().count(), 1);
        done(root);
    }

    #[test]
    fn revert_needs_a_save_first() {
        let (h, root) = host("revert-unsaved");
        let e = revert(&h).unwrap_err();
        assert_eq!((e.0, e.1.as_str()), (409, NOT_SAVED_YET));
        done(root);
    }

    #[test]
    fn save_then_open_round_trip() {
        let (h, root) = host("roundtrip");
        let v = save(&h, json!({ "name": "Stream night" })).unwrap();
        let file = h.dirs.sets.join("Stream night.etcher");
        assert!(file.is_file());
        assert_eq!(v["current"]["name"], "Stream night");
        assert_eq!(v["current"]["dirty"], false);
        assert_eq!(v["recent"][0]["name"], "Stream night");

        // The file carries only the chain the session uses, plugin settings included.
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(raw["format"], "etcher-set");
        assert_eq!(raw["version"], 1);
        assert!(raw["chains"].get("Voice").is_some() && raw["chains"].get("Spare").is_none());
        assert_eq!(raw["chains"]["Voice"]["effects"][0]["state"], "AAEC");

        // Change things, then open the set again.
        *h.session.borrow_mut() = session_with("", "Headphones");
        assert_eq!(view(&h).unwrap()["current"]["dirty"], true);
        let v = open(&h, json!({ "path": file.to_string_lossy() })).unwrap();
        assert_eq!(h.session().master.to, "Speakers");
        assert_eq!(h.session().tracks[0].effects, "Voice");
        assert_eq!(v["current"]["dirty"], false);
        assert_eq!(v["current"]["path"], file.to_string_lossy().as_ref());
        // The old setup was saved aside first.
        let backups: Vec<_> = std::fs::read_dir(h.dirs.backups()).unwrap().flatten().collect();
        assert_eq!(backups.len(), 1);
        assert!(backups[0].path().join("session.json").is_file() && backups[0].path().join("effects.json").is_file());
        done(root);
    }

    #[test]
    fn saving_again_goes_back_to_the_same_file_and_clears_dirty() {
        let (h, root) = host("resave");
        save(&h, json!({ "name": "A" })).unwrap();
        h.session.borrow_mut().master.volume = 0.5;
        assert_eq!(view(&h).unwrap()["current"]["dirty"], true);
        let v = save(&h, json!({})).unwrap();
        assert_eq!(v["current"]["dirty"], false);
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(h.dirs.sets.join("A.etcher")).unwrap()).unwrap();
        assert_eq!(raw["session"]["master"]["volume"], 0.5);
        // An explicit path wins over a name.
        let other = root.join("elsewhere").join("Mine");
        let v = save(&h, json!({ "path": other.to_string_lossy(), "name": "ignored" })).unwrap();
        assert!(root.join("elsewhere").join("Mine.etcher").is_file());
        assert_eq!(v["current"]["name"], "Mine");
        done(root);
    }

    #[test]
    fn untitled_save_needs_a_name() {
        let (h, root) = host("untitled");
        let e = save(&h, json!({})).unwrap_err();
        assert_eq!(e.0, 409);
        assert_eq!(e.1, NEED_NAME);
        assert_eq!(error_body(&e.1)["need"], "name");
        assert!(!h.dirs.sets.exists(), "nothing should be created yet");
        let e = save(&h, json!({ "name": "  ..  " })).unwrap_err();
        assert_eq!(e.0, 400);
        done(root);
    }

    #[test]
    fn opening_overwrites_same_name_chains_and_keeps_the_rest() {
        let (h, root) = host("chains");
        save(&h, json!({ "name": "S" })).unwrap();
        // The library now has a different Voice and a new chain.
        {
            let mut fx = h.fx.borrow_mut();
            fx.chains[0] = chain("Voice", 77.0);
            fx.chains.push(chain("Extra", 5.0));
        }
        open(&h, json!({ "path": h.dirs.sets.join("S.etcher").to_string_lossy() })).unwrap();
        let fx = h.fx();
        assert_eq!(fx.chain("Voice").unwrap().effects[0].kind, "plugin");
        assert_eq!(fx.chain("Voice").unwrap().effects[0].state, "AAEC");
        assert!(fx.chain("Extra").is_some() && fx.chain("Spare").is_some());
        // And it reached effects.json.
        let on_disk: FxFile = serde_json::from_str(&std::fs::read_to_string(&h.dirs.effects_file).unwrap()).unwrap();
        assert_eq!(on_disk.chain("Voice").unwrap().effects[0].kind, "plugin");
        done(root);
    }

    #[test]
    fn a_wrong_file_is_refused_and_nothing_changes() {
        let (h, root) = host("wrong");
        let before = h.session();
        std::fs::create_dir_all(&h.dirs.sets).unwrap();
        let a = h.dirs.sets.join("a.etcher");
        std::fs::write(&a, r#"{"format":"something-else","version":1}"#).unwrap();
        let e = open(&h, json!({ "path": a.to_string_lossy() })).unwrap_err();
        assert_eq!(e, (400, "That file is not an Etcher set.".to_string()));
        let b = h.dirs.sets.join("b.etcher");
        std::fs::write(&b, "not json at all").unwrap();
        assert_eq!(open(&h, json!({ "path": b.to_string_lossy() })).unwrap_err().0, 400);
        let c = h.dirs.sets.join("c.etcher");
        std::fs::write(&c, r#"{"format":"etcher-set","version":9,"name":"x","session":{}}"#).unwrap();
        assert!(open(&h, json!({ "path": c.to_string_lossy() })).unwrap_err().1.contains("newer Etcher"));
        assert_eq!(open(&h, json!({ "path": root.join("missing.etcher").to_string_lossy() })).unwrap_err().0, 400);
        assert_eq!(h.session(), before);
        assert!(!h.dirs.backups().exists(), "a refused file makes no backup");
        done(root);
    }

    #[test]
    fn backups_keep_the_newest_twenty() {
        let root = tmp("prune");
        for i in 0..25 {
            std::fs::create_dir_all(root.join(format!("20261124-1200{i:02}"))).unwrap();
        }
        prune(&root, 20);
        let mut left: Vec<String> = std::fs::read_dir(&root).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left.len(), 20);
        assert_eq!(left[0], "20261124-120005");
        assert_eq!(left[19], "20261124-120024");
        // Backups made in the same second don't collide.
        let (h, r2) = host("prune2");
        let a = backup(&h.dirs).unwrap();
        let b = backup(&h.dirs).unwrap();
        assert_ne!(a, b);
        done(root);
        done(r2);
    }

    #[test]
    fn the_backup_holds_mixer_changes_not_yet_on_disk() {
        let (h, root) = host("backup-live");
        session::save(&h.dirs.session_file, &h.session()).unwrap();
        // Auto-save off: the mixer moves on, the file does not.
        h.session.borrow_mut().master.to = "Changed after saving".into();
        new_set(&h).unwrap();
        let dir = std::fs::read_dir(h.dirs.backups()).unwrap().flatten().next().unwrap().path();
        let kept: Session = serde_json::from_str(&std::fs::read_to_string(dir.join("session.json")).unwrap()).unwrap();
        assert_eq!(kept.master.to, "Changed after saving");
        done(root);
    }

    #[test]
    fn new_set_uses_the_default_or_a_blank_set() {
        let (h, root) = host("new");
        // No default yet: blank, master stays where it plays.
        let v = new_set(&h).unwrap();
        assert!(h.session().tracks.is_empty() && h.session().returns.is_empty());
        assert_eq!(h.session().master.to, "Speakers");
        assert_eq!(v["current"]["name"], "Untitled");
        assert_eq!(v["current"]["path"], Value::Null);
        assert_eq!(v["current"]["dirty"], false);
        assert_eq!(v["default_exists"], false);

        // Save a setup as the default, change things, start a new set.
        *h.session.borrow_mut() = session_with("Voice", "Speakers");
        let v = set_default(&h).unwrap();
        assert_eq!(v["default_exists"], true);
        *h.session.borrow_mut() = session_with("", "Headphones");
        h.fx.borrow_mut().chains.retain(|c| c.name != "Voice");
        let v = new_set(&h).unwrap();
        assert_eq!(h.session().tracks[0].name, "Mic");
        assert_eq!(h.session().master.to, "Speakers");
        assert!(h.fx().chain("Voice").is_some(), "the default's chains come back");
        assert_eq!(v["current"]["path"], Value::Null);
        assert_eq!(v["current"]["dirty"], false);

        let v = clear_default(&h).unwrap();
        assert_eq!(v["default_exists"], false);
        assert!(clear_default(&h).is_ok());
        done(root);
    }

    #[test]
    fn first_start_begins_from_the_default_set() {
        let (h, root) = host("first");
        set_default(&h).unwrap();
        // A fresh install: no session file, and an effects file without the chain.
        std::fs::remove_file(&h.dirs.session_file).unwrap();
        crate::fx::save(&h.dirs.effects_file, &FxFile { chains: vec![chain("Other", 1.0)], ..Default::default() }).unwrap();
        assert!(first_start_from_default(&h.dirs));
        let s: Session = serde_json::from_str(&std::fs::read_to_string(&h.dirs.session_file).unwrap()).unwrap();
        assert_eq!(s.tracks[0].name, "Mic");
        let fx: FxFile = serde_json::from_str(&std::fs::read_to_string(&h.dirs.effects_file).unwrap()).unwrap();
        assert!(fx.chain("Voice").is_some() && fx.chain("Other").is_some());
        // With a session already there, nothing happens; same with no default.
        assert!(!first_start_from_default(&h.dirs));
        std::fs::remove_file(&h.dirs.session_file).unwrap();
        clear_default(&h).unwrap();
        assert!(!first_start_from_default(&h.dirs));
        done(root);
    }

    #[test]
    fn midi_buttons_travel_only_when_asked() {
        let (h, root) = host("midi");
        *h.midi.borrow_mut() = Some(json!({ "port": "Mackie2Daw", "map": [] }));
        save(&h, json!({ "name": "plain" })).unwrap();
        save(&h, json!({ "name": "withmidi", "midi": true })).unwrap();
        let raw = |n: &str| -> Value { serde_json::from_str(&std::fs::read_to_string(h.dirs.sets.join(n)).unwrap()).unwrap() };
        assert!(raw("plain.etcher").get("midi").is_none());
        assert_eq!(raw("withmidi.etcher")["midi"]["port"], "Mackie2Daw");
        // Opening leaves the owner's buttons alone unless asked.
        *h.midi.borrow_mut() = Some(json!({ "port": "Mine", "map": [] }));
        let p = h.dirs.sets.join("withmidi.etcher").to_string_lossy().into_owned();
        open(&h, json!({ "path": p })).unwrap();
        assert_eq!(h.midi.borrow().as_ref().unwrap()["port"], "Mine");
        open(&h, json!({ "path": p, "midi": true })).unwrap();
        assert_eq!(h.midi.borrow().as_ref().unwrap()["port"], "Mackie2Daw");
        done(root);
    }

    #[test]
    fn a_set_with_missing_devices_still_opens() {
        let (h, root) = host("devices");
        let set = json!({
            "format": "etcher-set", "version": 1, "name": "Friend",
            "session": {
                "tracks": [{ "id": "t1", "name": "Mic", "from": { "device": "Some mic nobody here owns" }, "to": "device:Gone speakers" }],
                "returns": [], "master": { "to": "ASIO:Not installed 1/2" }
            },
            "chains": {}
        });
        std::fs::create_dir_all(&h.dirs.sets).unwrap();
        let f = h.dirs.sets.join("friend.etcher");
        std::fs::write(&f, set.to_string()).unwrap();
        let v = open(&h, json!({ "path": f.to_string_lossy() })).unwrap();
        assert_eq!(v["current"]["name"], "Friend");
        assert_eq!(h.session().master.to, "ASIO:Not installed 1/2");
        done(root);
    }

    #[test]
    fn save_as_needs_a_place() {
        let (h, root) = host("saveas");
        assert_eq!(save_as(&h, json!({})).unwrap_err().1, NEED_NAME);
        let p = root.join("friend-copy.etcher");
        let v = save_as(&h, json!({ "path": p.to_string_lossy() })).unwrap();
        assert!(p.is_file());
        assert_eq!(v["current"]["name"], "friend-copy");
        done(root);
    }

    #[test]
    fn file_names_are_cleaned() {
        assert_eq!(clean_file_name(" a/b:c*? "), "a b c");
        assert_eq!(clean_file_name("..."), "");
        assert_eq!(clean_file_name(&"x".repeat(200)).len(), 80);
    }
}
