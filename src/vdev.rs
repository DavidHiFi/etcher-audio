//! Windows sound devices for tracks (the Wave Link idea): the Etcher virtual
//! audio driver has a fixed pool of endpoints, and a track or return can own
//! one. Attaching shows an endpoint in Windows Sound under the track's name,
//! detaching hides it again and puts the old name back.
//!
//! The pool: "Etcher Virtual Input N" (microphone side, what apps record;
//! Etcher writes into it straight through the driver, see `ringfeed`) and
//! "Etcher Virtual Output N" (the speaker apps play into). A track that feeds
//! apps takes Input N; a track that apps play into takes Output N. "Etcher
//! Feed N" was the old driver's playing end for Input N; the name still
//! parses so older setups keep working.
//!
//! Changing a device's state or name needs admin, so the changes run in the
//! small helper `etcher-devices.exe` (one job per run). Everything here that
//! decides which endpoint to use is plain code with no Windows calls, so it is
//! tested without the driver. HARD RULE: only an endpoint whose device is
//! "Etcher Virtual Audio" is ever touched; `guard` refuses anything else
//! (VB-Matrix, VAIO, real hardware) before any call is made.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// The device name the driver gives its endpoints. The one thing we touch.
pub const DEVICE: &str = "Etcher Virtual Audio";
/// How long one helper run may take before we give up on it.
const HELPER_TIMEOUT_MS: u32 = 30_000;
/// Longest name written to a device.
const NAME_MAX: usize = 48;

static LOCK: Mutex<()> = Mutex::new(());

// Windows endpoints are shared across profiles. Set this before starting a
// disposable Etcher process so it cannot claim or change the installed pool.
const DISABLE_VDEV: &str = "ETCHER_DISABLE_VDEV";
const VDEV_DISABLED: &str = "Etcher virtual device management is disabled for this process";

fn disabled() -> bool {
    std::env::var_os(DISABLE_VDEV).as_deref() == Some(std::ffi::OsStr::new("1"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Input,
    Output,
    Feed,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Input => "Etcher Virtual Input",
            Kind::Output => "Etcher Virtual Output",
            Kind::Feed => "Etcher Feed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Slot {
    pub kind: Kind,
    pub n: u8,
}

/// "Etcher Virtual Input 3" and so on.
pub fn canonical(s: Slot) -> String {
    format!("{} {}", s.kind.label(), s.n)
}

/// The slot a pristine endpoint name stands for. None for any other name.
pub fn parse_slot(name: &str) -> Option<Slot> {
    let n = name.trim();
    for kind in [Kind::Input, Kind::Output, Kind::Feed] {
        if let Some(rest) = n.strip_prefix(kind.label()) {
            let rest = rest.trim();
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(num) = rest.parse::<u8>() {
                    return Some(Slot { kind, n: num });
                }
            }
        }
    }
    None
}

/// The driver's own filter name, like "topologyetcherout2", mapped to a slot.
fn slot_from_link(link: &str) -> Option<Slot> {
    for (prefix, kind) in [("topologyetcherfeed", Kind::Feed), ("topologyetcherout", Kind::Output), ("topologyetcherin", Kind::Input)] {
        if let Some(num) = link.strip_prefix(prefix) {
            if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(n) = num.parse::<u8>() {
                    return Some(Slot { kind, n });
                }
            }
        }
    }
    None
}

/// One audio endpoint, as the helper and the server see it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VEndpoint {
    pub id: String,
    /// What Windows Sound shows: "<name> (<device>)".
    pub name: String,
    /// The endpoint's own description, the part we rename.
    pub desc: String,
    /// The device it belongs to ("Etcher Virtual Audio" for ours).
    pub device: String,
    /// "capture" or "render".
    pub direction: String,
    pub enabled: bool,
    /// Windows endpoint state bits (1 active, 2 disabled, 4 not present, 8 unplugged).
    pub state: u32,
    pub slot: Option<Slot>,
}

/// Refuse anything that is not an Etcher Virtual Audio endpoint. Run this
/// before every change, on a fresh read of the endpoint.
pub fn guard(e: &VEndpoint) -> Result<(), String> {
    if e.device.trim().eq_ignore_ascii_case(DEVICE) {
        Ok(())
    } else {
        Err(format!("Refused: \"{}\" belongs to \"{}\", not {DEVICE}. Etcher only changes its own virtual devices.", e.name, e.device))
    }
}

/// Clean a track name into a device name.
pub fn clean_name(raw: &str) -> Result<String, String> {
    let s: String = raw.chars().filter(|c| !c.is_control()).collect();
    let s = s.trim();
    if s.is_empty() {
        return Err("The device needs a name".into());
    }
    Ok(s.chars().take(NAME_MAX).collect())
}

/// The pictures a device can wear come from Windows' own sound and device
/// icon files only, so the admin helper never writes a made-up path.
const ICON_FILES: [&str; 2] = ["mmres", "ddores"];

/// "mmres:3004" -> "%windir%\system32\mmres.dll,-3004". None for anything else.
pub fn icon_path(key: &str) -> Option<String> {
    let (file, id) = key.trim().split_once(':')?;
    let file = file.to_ascii_lowercase();
    if !ICON_FILES.contains(&file.as_str()) {
        return None;
    }
    let id: u16 = id.parse().ok().filter(|&n| n > 0)?;
    Some(format!("%windir%\\system32\\{file}.dll,-{id}"))
}

/// A stored path back to its short key ("mmres:3004").
pub fn icon_key(path: &str) -> Option<String> {
    let p = path.trim().to_ascii_lowercase();
    let rest = p.strip_prefix("%windir%\\system32\\")?;
    let (file, id) = rest.split_once(".dll,-")?;
    let key = format!("{file}:{id}");
    icon_path(&key).map(|_| key)
}

/// A picture that fits what the device is for, guessed from its name.
pub fn default_icon(kind: Kind, name: &str) -> &'static str {
    let n = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&["desktop", "system", "windows", "visual"]) {
        "ddores:2102"
    } else if has(&["discord", "chat", "voice", "call", "halocord", "teams", "zoom"]) {
        "mmres:3015"
    } else if has(&["game"]) {
        "ddores:2207"
    } else if has(&["music", "spotify", "dopamine", "tidal", "song"]) {
        "ddores:2308"
    } else if has(&["browser", "youtube", "video", "movie", "chrome", "firefox"]) {
        "ddores:2109"
    } else if has(&["obs", "record", "stream", "capture"]) {
        "ddores:2552"
    } else if has(&["soundboard", "sfx", "alert", "board"]) {
        "mmres:3018"
    } else if has(&["mic"]) {
        "mmres:3014"
    } else if has(&["headphone", "monitor"]) {
        "mmres:3011"
    } else if kind == Kind::Input {
        "mmres:3014"
    } else {
        "mmres:3004"
    }
}

/// What a track owns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Assignment {
    /// Input (apps record from it) or Output (apps play into it).
    pub kind: Kind,
    pub n: u8,
    pub endpoint: String,
    /// The name to put back on detach.
    pub original: String,
    /// The name the device carries now.
    pub name: String,
    /// The picture Windows shows for it, like "%windir%\system32\mmres.dll,-3012".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// devices.json: which track owns which endpoint.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub assigned: BTreeMap<String, Assignment>,
    // Why the file could not be read; empty when it was fine or missing. Never saved.
    #[serde(skip)]
    pub bad: String,
}

pub fn store_path() -> PathBuf {
    crate::settings::dir().join("devices.json")
}

impl Store {
    pub fn load(path: &Path) -> Store {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            // No file yet: a fresh start.
            Err(_) => return Store::default(),
        };
        match serde_json::from_str(&text) {
            Ok(s) => s,
            // A broken file is never treated as empty: Tidy would rename and hide every device.
            Err(e) => Store { bad: format!("devices.json could not be read ({e}), so nothing was changed. Fix or remove it, then try again."), ..Store::default() },
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("devices.json: {e}"))?;
        }
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| format!("devices.json: {e}"))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("devices.json: {e}"))
    }

    pub fn owns_endpoint(&self, id: &str) -> bool {
        self.assigned.values().any(|a| a.endpoint == id)
    }

    fn slot_taken(&self, kind: Kind, n: u8) -> bool {
        self.assigned.values().any(|a| a.kind == kind && a.n == n)
    }
}

/// One change to one endpoint, run by the helper.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Step {
    Show { id: String },
    Hide { id: String },
    Rename { id: String, name: String },
    /// `icon` is a full path from `icon_path`.
    Icon { id: String, icon: String },
}

impl Step {
    pub fn id(&self) -> &str {
        match self {
            Step::Show { id } | Step::Hide { id } | Step::Rename { id, .. } | Step::Icon { id, .. } => id,
        }
    }
}

/// Something that carries out steps with admin rights.
pub trait Runner {
    fn run(&self, steps: &[Step]) -> Result<(), String>;
}

/// Pick the lowest free slot of `kind` (Input or Output). An endpoint that
/// fails the guard is never picked.
pub fn pick(eps: &[VEndpoint], store: &Store, kind: Kind) -> Result<VEndpoint, String> {
    if kind == Kind::Feed {
        return Err("Feeds are gone; an input track takes an Input".into());
    }
    let ours: Vec<&VEndpoint> = eps.iter().filter(|e| guard(e).is_ok()).collect();
    if ours.is_empty() {
        return Err("The Etcher driver isn't installed".into());
    }
    let find = |k: Kind, n: u8| ours.iter().find(|e| e.slot == Some(Slot { kind: k, n })).copied();
    let mut slots: Vec<u8> = ours.iter().filter_map(|e| e.slot).filter(|s| s.kind == kind).map(|s| s.n).collect();
    slots.sort_unstable();
    slots.dedup();
    for n in slots {
        if store.slot_taken(kind, n) {
            continue;
        }
        let Some(main) = find(kind, n) else { continue };
        if store.owns_endpoint(&main.id) {
            continue;
        }
        return Ok(main.clone());
    }
    let what = if kind == Kind::Input { "input" } else { "output" };
    Err(format!("All Etcher {what} devices are in use. Remove one from another track first."))
}

fn by_id<'a>(eps: &'a [VEndpoint], id: &str) -> Option<&'a VEndpoint> {
    eps.iter().find(|e| e.id == id)
}

/// Load the store, refusing a file that could not be read: saving over it
/// would silently lose every assignment in it.
fn load_checked(path: &Path) -> Result<Store, String> {
    let s = Store::load(path);
    if s.bad.is_empty() {
        Ok(s)
    } else {
        Err(s.bad)
    }
}

/// Give a track a Windows device. Runs the steps first and saves devices.json
/// only when they worked.
pub fn attach(path: &Path, eps: &[VEndpoint], runner: &dyn Runner, track: &str, kind: Kind, name: &str, icon: Option<&str>) -> Result<Assignment, String> {
    let track = track.trim();
    if track.is_empty() {
        return Err("Which track?".into());
    }
    let name = clean_name(name)?;
    // A track name shaped like a canonical slot name ("Etcher Virtual
    // Input 2") would later read back as that slot on a disabled endpoint.
    // Internal renames to canonical names (detach restore, tidy) bypass
    // this check on purpose: they run through exec_step, not attach/edit.
    if parse_slot(&name).is_some() {
        return Err(format!("\"{name}\" is the name of an Etcher device itself. Give this device a different name"));
    }
    let mut store = load_checked(path)?;
    if let Some(a) = store.assigned.get(track) {
        if a.kind == kind {
            return Ok(a.clone());
        }
        return Err(format!("This track already has an {} device. Remove it first.", if a.kind == Kind::Input { "input" } else { "output" }));
    }
    let main = pick(eps, &store, kind)?;
    guard(&main)?;
    let slot = main.slot.ok_or("The device has no slot")?;
    let icon = icon.and_then(icon_path).or_else(|| icon_path(default_icon(kind, &name))).ok_or("Unknown icon")?;
    let a = Assignment { kind, n: slot.n, endpoint: main.id.clone(), original: canonical(slot), name: name.clone(), icon: Some(icon.clone()) };
    let steps = vec![
        Step::Show { id: main.id.clone() },
        Step::Rename { id: main.id.clone(), name: name.clone() },
        Step::Icon { id: main.id.clone(), icon },
    ];
    runner.run(&steps)?;
    store.assigned.insert(track.to_string(), a.clone());
    store.save(path)?;
    Ok(a)
}

/// Take a track's device away: names back, endpoints hidden, slot free.
pub fn detach(path: &Path, eps: &[VEndpoint], runner: &dyn Runner, track: &str) -> Result<bool, String> {
    let mut store = load_checked(path)?;
    let Some(a) = store.assigned.get(track.trim()).cloned() else { return Ok(false) };
    let mut steps = Vec::new();
    // A device that is already gone (driver removed) has nothing to undo.
    if let Some(e) = by_id(eps, &a.endpoint) {
        guard(e)?;
        steps.push(Step::Rename { id: a.endpoint.clone(), name: a.original.clone() });
        steps.push(Step::Hide { id: a.endpoint.clone() });
    }
    if !steps.is_empty() {
        runner.run(&steps)?;
    }
    store.assigned.remove(track.trim());
    store.save(path)?;
    Ok(true)
}

/// Rename a track's device.
pub fn rename(path: &Path, eps: &[VEndpoint], runner: &dyn Runner, track: &str, name: &str) -> Result<Assignment, String> {
    edit(path, eps, runner, track, Some(name), None)
}

/// Change a track's device name, picture or both in one helper run.
/// `icon` is a short key like "mmres:3004".
pub fn edit(path: &Path, eps: &[VEndpoint], runner: &dyn Runner, track: &str, name: Option<&str>, icon: Option<&str>) -> Result<Assignment, String> {
    let mut store = load_checked(path)?;
    let a = store.assigned.get(track.trim()).cloned().ok_or("This track has no Windows device yet")?;
    let name = match name {
        Some(n) => {
            let n = clean_name(n)?;
            if parse_slot(&n).is_some() {
                return Err(format!("\"{n}\" is the name of an Etcher device itself. Give this device a different name"));
            }
            n
        }
        None => a.name.clone(),
    };
    let icon = match icon {
        Some(k) => Some(icon_path(k).ok_or("Unknown icon")?),
        None => a.icon.clone(),
    };
    let mut steps = Vec::new();
    if name != a.name {
        steps.push(Step::Rename { id: a.endpoint.clone(), name: name.clone() });
    }
    if let Some(i) = icon.as_ref().filter(|i| a.icon.as_ref() != Some(*i)) {
        steps.push(Step::Icon { id: a.endpoint.clone(), icon: i.clone() });
    }
    if steps.is_empty() {
        return Ok(a);
    }
    let e = by_id(eps, &a.endpoint).ok_or("The device is missing from Windows. Is the driver installed?")?;
    guard(e)?;
    runner.run(&steps)?;
    let a = Assignment { name, icon, ..a };
    store.assigned.insert(track.trim().to_string(), a.clone());
    store.save(path)?;
    Ok(a)
}

/// Steps that hide every Etcher endpoint no track owns, and put the plain
/// name on any whose name is still the Windows default ("Speakers").
pub fn tidy_steps(eps: &[VEndpoint], store: &Store) -> Vec<Step> {
    let mut steps = Vec::new();
    for e in eps.iter().filter(|e| guard(e).is_ok()) {
        if store.owns_endpoint(&e.id) {
            continue;
        }
        if let Some(s) = e.slot {
            if e.desc != canonical(s) {
                steps.push(Step::Rename { id: e.id.clone(), name: canonical(s) });
            }
        }
        if e.enabled {
            steps.push(Step::Hide { id: e.id.clone() });
        }
    }
    steps
}

/// Put every track's device back the way devices.json says: the endpoint for
/// its slot (it changes when the driver is reinstalled), shown, named and
/// with its picture. Returns the steps and the store with fresh endpoint ids.
pub fn repair_steps(eps: &[VEndpoint], store: &Store) -> (Vec<Step>, Store) {
    let mut steps = Vec::new();
    let mut fixed = store.clone();
    for a in fixed.assigned.values_mut() {
        let slot = Slot { kind: a.kind, n: a.n };
        // By slot normally. A disabled endpoint wearing its track's name has
        // no slot to match (its description is the track name, not the
        // canonical name kept in `original`), so fall back to the endpoint
        // id it already carries: same install, id unchanged, still repairable.
        let Some(e) = eps.iter().find(|e| guard(e).is_ok() && e.slot == Some(slot))
            .or_else(|| eps.iter().find(|e| guard(e).is_ok() && e.id == a.endpoint)) else { continue };
        a.endpoint = e.id.clone();
        a.original = canonical(slot);
        if !e.enabled {
            steps.push(Step::Show { id: e.id.clone() });
        }
        if e.desc != a.name {
            steps.push(Step::Rename { id: e.id.clone(), name: a.name.clone() });
        }
        let icon = a.icon.clone().filter(|i| icon_key(i).is_some()).or_else(|| icon_path(default_icon(a.kind, &a.name)));
        if let Some(i) = icon {
            steps.push(Step::Icon { id: e.id.clone(), icon: i.clone() });
            a.icon = Some(i);
        }
    }
    (steps, fixed)
}

/// Drop claims whose track is no longer in the set, so Tidy can hide that
/// device again instead of restoring it for ever. Keys are "<track>",
/// "<track>:from" or "<track>:to" (see `api_key`).
pub fn forget_gone(store: &mut Store, live: &[String]) {
    store.assigned.retain(|k, _| live.iter().any(|t| t == k.split(':').next().unwrap_or("")));
}

pub fn tidy(path: &Path, eps: &[VEndpoint], runner: &dyn Runner, live: &[String]) -> Result<usize, String> {
    let mut store = load_checked(path)?;
    forget_gone(&mut store, live);
    let (mut steps, fixed) = repair_steps(eps, &store);
    steps.extend(tidy_steps(eps, &fixed));
    if !steps.is_empty() {
        runner.run(&steps)?;
    }
    if fixed != store {
        fixed.save(path)?;
    }
    Ok(steps.len())
}

// ---------------------------------------------------------------------------
// Windows side: listing and the guarded changes.
// ---------------------------------------------------------------------------

use windows::core::{interface, Error, IUnknown, IUnknown_Vtbl, GUID, HRESULT, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::{PKEY_DeviceInterface_FriendlyName, PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName};
use windows::Win32::Media::Audio::{eCapture, eRender, IDeviceTopology, IMMDevice, IMMDeviceCollection, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_DISABLED};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ, STGM_READWRITE};

/// The same call Sound settings makes for Disable and Enable. The Windows 7
/// to 11 shape of the interface, so only SetEndpointVisibility is used; the
/// other slots keep the table in order.
// Method names are IPolicyConfig's own COM names and must stay exactly as
// they are; the rename would not change the vtable but would hide intent.
#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    unsafe fn GetMixFormat(&self, name: PCWSTR, fmt: *mut *mut core::ffi::c_void) -> HRESULT;
    unsafe fn GetDeviceFormat(&self, name: PCWSTR, default: i32, fmt: *mut *mut core::ffi::c_void) -> HRESULT;
    unsafe fn ResetDeviceFormat(&self, name: PCWSTR) -> HRESULT;
    unsafe fn SetDeviceFormat(&self, name: PCWSTR, a: *mut core::ffi::c_void, b: *mut core::ffi::c_void) -> HRESULT;
    unsafe fn GetProcessingPeriod(&self, name: PCWSTR, default: i32, a: *mut i64, b: *mut i64) -> HRESULT;
    unsafe fn SetProcessingPeriod(&self, name: PCWSTR, a: *mut i64) -> HRESULT;
    unsafe fn GetShareMode(&self, name: PCWSTR, mode: *mut core::ffi::c_void) -> HRESULT;
    unsafe fn SetShareMode(&self, name: PCWSTR, mode: *mut core::ffi::c_void) -> HRESULT;
    unsafe fn GetPropertyValue(&self, name: PCWSTR, store: i32, key: *const core::ffi::c_void, value: *mut core::ffi::c_void) -> HRESULT;
    unsafe fn SetPropertyValue(&self, name: PCWSTR, store: i32, key: *const core::ffi::c_void, value: *mut core::ffi::c_void) -> HRESULT;
    unsafe fn SetDefaultEndpoint(&self, name: PCWSTR, role: i32) -> HRESULT;
    unsafe fn SetEndpointVisibility(&self, name: PCWSTR, visible: i32) -> HRESULT;
}

const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn prop_string(dev: &IMMDevice, key: &windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY) -> String {
    let Ok(store) = dev.OpenPropertyStore(STGM_READ) else { return String::new() };
    store
        .GetValue(key)
        .ok()
        .and_then(|pv| windows::core::BSTR::try_from(&pv).ok())
        .map(|b| b.to_string())
        .unwrap_or_default()
}

unsafe fn link_slot(dev: &IMMDevice) -> Option<Slot> {
    let topo: IDeviceTopology = dev.Activate(CLSCTX_ALL, None).ok()?;
    let conn = topo.GetConnector(0).ok()?;
    let p = conn.GetDeviceIdConnectedTo().ok()?;
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    slot_from_link(&s.rsplit('\\').next()?.to_lowercase())
}

/// Every endpoint of the Etcher device, in any state (active, disabled).
/// Endpoints of other devices are skipped without being looked at further.
pub fn list() -> Result<Vec<VEndpoint>, String> {
    if disabled() {
        return Ok(Vec::new());
    }
    crate::wasapi::init_com();
    let mut out = Vec::new();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| format!("audio: {e}"))?;
        for (flow, dir) in [(eRender, "render"), (eCapture, "capture")] {
            let coll: IMMDeviceCollection = en.EnumAudioEndpoints(flow, DEVICE_STATE(15)).map_err(|e| format!("audio: {e}"))?;
            let n = coll.GetCount().map_err(|e| e.to_string())?;
            for i in 0..n {
                let Ok(dev) = coll.Item(i) else { continue };
                let device = prop_string(&dev, &PKEY_DeviceInterface_FriendlyName);
                if !device.trim().eq_ignore_ascii_case(DEVICE) {
                    continue;
                }
                let Ok(id_ptr) = dev.GetId() else { continue };
                let id = id_ptr.to_string().unwrap_or_default();
                CoTaskMemFree(Some(id_ptr.0.cast()));
                let state = dev.GetState().map(|s| s.0).unwrap_or(0);
                let desc = prop_string(&dev, &PKEY_Device_DeviceDesc);
                // The topology link names the slot in any state; a disabled
                // endpoint wearing its track's name has no slot in its
                // description, so ask the driver link first.
                let slot = link_slot(&dev).or_else(|| parse_slot(&desc));
                out.push(VEndpoint {
                    id,
                    name: prop_string(&dev, &PKEY_Device_FriendlyName),
                    desc,
                    device,
                    direction: dir.into(),
                    enabled: state & DEVICE_STATE_DISABLED.0 == 0 && state & 4 == 0,
                    state,
                    slot,
                });
            }
        }
    }
    out.sort_by(|a, b| (a.direction.as_str(), a.slot, &a.id).cmp(&(b.direction.as_str(), b.slot, &b.id)));
    Ok(out)
}

/// Carry out one step on one endpoint. Reads the endpoint fresh and refuses
/// anything that is not an Etcher Virtual Audio endpoint. Needs admin.
pub fn exec_step(step: &Step) -> Result<(), String> {
    if disabled() {
        return Err(VDEV_DISABLED.into());
    }
    let id = step.id();
    let eps = list()?;
    let e = by_id(&eps, id).ok_or_else(|| format!("No Etcher device with id {id}"))?;
    guard(e)?;
    match step {
        Step::Show { .. } => set_visible(id, true),
        Step::Hide { .. } => set_visible(id, false),
        Step::Rename { name, .. } => set_desc(id, &clean_name(name)?),
        Step::Icon { icon, .. } => {
            let key = icon_key(icon).ok_or("Refused: that picture is not one of Windows' own sound icons")?;
            set_icon(id, &icon_path(&key).ok_or("Unknown icon")?)
        }
    }
}

/// The picture Windows Sound shows for an endpoint.
const PKEY_ENDPOINT_ICON: windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY =
    windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY { fmtid: GUID::from_u128(0x259abffc_50a7_47ce_af08_68c9a7d73366), pid: 12 };

fn set_icon(id: &str, icon: &str) -> Result<(), String> {
    crate::wasapi::init_com();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        let w = wide(id);
        let dev = en.GetDevice(PCWSTR(w.as_ptr())).map_err(|e| format!("device: {e}"))?;
        let store = dev.OpenPropertyStore(STGM_READWRITE).map_err(|e| format!("Changing the picture needs admin: {e}"))?;
        let pv = crate::wasapi::lpwstr_variant(icon);
        store.SetValue(&PKEY_ENDPOINT_ICON, &pv).map_err(|e| format!("Picture change failed: {e}"))?;
        store.Commit().map_err(|e| format!("Picture change failed: {e}"))
    }
}

/// The icon as an .ico file, for the picker in the app. Reads the picture
/// straight out of Windows' own file; nothing is saved.
pub fn icon_file(key: &str) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::{FindResourceW, LoadLibraryExW, LoadResource, LockResource, SizeofResource, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_AS_IMAGE_RESOURCE};
    use windows::Win32::UI::WindowsAndMessaging::{RT_GROUP_ICON, RT_ICON};
    icon_path(key).ok_or("Unknown icon")?;
    let (file, id) = key.trim().split_once(':').ok_or("Unknown icon")?;
    let id: u16 = id.parse().map_err(|_| "Unknown icon")?;
    let file = file.to_ascii_lowercase();
    let windir = std::env::var("windir").unwrap_or_else(|_| r"C:\Windows".into());
    unsafe fn res(m: HMODULE, id: u16, ty: PCWSTR) -> Option<Vec<u8>> {
        let r = FindResourceW(m, PCWSTR(id as usize as *const u16), ty);
        if r.is_invalid() {
            return None;
        }
        let size = SizeofResource(m, r) as usize;
        let p = LockResource(LoadResource(m, r).ok()?) as *const u8;
        (!p.is_null() && size > 0).then(|| std::slice::from_raw_parts(p, size).to_vec())
    }
    for dll in [format!(r"{windir}\System32\{file}.dll"), format!(r"{windir}\SystemResources\{file}.dll.mun")] {
        let w = wide(&dll);
        let Ok(m) = (unsafe { LoadLibraryExW(PCWSTR(w.as_ptr()), None, LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE) }) else { continue };
        let out = (|| unsafe {
            let grp = res(m, id, RT_GROUP_ICON)?;
            let count = u16::from_le_bytes([*grp.get(4)?, *grp.get(5)?]) as usize;
            // Pick one picture: the biggest up to 64 px, else the biggest there is.
            let mut best: Option<(u32, &[u8])> = None;
            let mut fallback: Option<(u32, &[u8])> = None;
            for i in 0..count {
                let e = grp.get(6 + i * 14..6 + i * 14 + 14)?;
                let w = if e[0] == 0 { 256 } else { e[0] as u32 };
                if w <= 64 && best.map_or(true, |(bw, _)| w > bw) {
                    best = Some((w, e));
                }
                if fallback.map_or(true, |(bw, _)| w > bw) {
                    fallback = Some((w, e));
                }
            }
            let (_, e) = best.or(fallback)?;
            let rid = u16::from_le_bytes([e[12], e[13]]);
            let data = res(m, rid, RT_ICON)?;
            let mut ico = Vec::with_capacity(22 + data.len());
            ico.extend_from_slice(&[0, 0, 1, 0, 1, 0]);
            ico.extend_from_slice(&e[..8]);
            ico.extend_from_slice(&(data.len() as u32).to_le_bytes());
            ico.extend_from_slice(&22u32.to_le_bytes());
            ico.extend_from_slice(&data);
            Some(ico)
        })();
        unsafe {
            let _ = FreeLibrary(m);
        }
        if let Some(v) = out {
            return Ok(v);
        }
    }
    Err("That icon is missing from Windows".into())
}

fn set_visible(id: &str, visible: bool) -> Result<(), String> {
    crate::wasapi::init_com();
    unsafe {
        let pc: IPolicyConfig = CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL).map_err(|e| format!("policy config: {e}"))?;
        let w = wide(id);
        pc.SetEndpointVisibility(PCWSTR(w.as_ptr()), visible as i32).ok().map_err(|e: Error| format!("{} failed: {e}", if visible { "Show" } else { "Hide" }))
    }
}

fn set_desc(id: &str, name: &str) -> Result<(), String> {
    crate::wasapi::init_com();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        let w = wide(id);
        let dev = en.GetDevice(PCWSTR(w.as_ptr())).map_err(|e| format!("device: {e}"))?;
        let store = dev.OpenPropertyStore(STGM_READWRITE).map_err(|e| format!("Rename needs admin: {e}"))?;
        let pv = crate::wasapi::lpwstr_variant(name);
        store.SetValue(&PKEY_Device_DeviceDesc, &pv).map_err(|e| format!("Rename failed: {e}"))?;
        store.Commit().map_err(|e| format!("Rename failed: {e}"))
    }
}

// ---------------------------------------------------------------------------
// The elevated helper.
// ---------------------------------------------------------------------------

/// Runs steps through `etcher-devices.exe`, started with the runas verb.
pub struct Elevated;

fn helper_exe() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("ETCHER_DEVICES_EXE") {
        return Ok(PathBuf::from(p));
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let p = me.with_file_name("etcher-devices.exe");
    if p.exists() {
        Ok(p)
    } else {
        Err(format!("etcher-devices.exe is missing next to Etcher ({})", p.display()))
    }
}

/// Run the helper with the given arguments as admin, hidden, and wait.
pub fn run_helper(args: &str, timeout_ms: u32) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{GetExitCodeProcess, TerminateProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    if disabled() {
        return Err(VDEV_DISABLED.into());
    }
    let exe = helper_exe()?;
    let file = wide(&exe.to_string_lossy());
    let params = wide(args);
    let verb = wide("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: 0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info).map_err(|e| format!("Could not start the device helper: {e}"))?;
        let h = info.hProcess;
        let w = WaitForSingleObject(h, timeout_ms);
        let result = if w == WAIT_OBJECT_0 {
            let mut code = 0u32;
            let _ = GetExitCodeProcess(h, &mut code);
            if code == 0 { Ok(()) } else { Err(format!("exit {code}")) }
        } else {
            let _ = TerminateProcess(h, 1);
            Err("timed out".to_string())
        };
        let _ = CloseHandle(h);
        result
    }
}

fn quote(p: &Path) -> String {
    format!("\"{}\"", p.to_string_lossy())
}

/// Counts helper runs in this process, so no two runs share file names.
static RUN_SEQ: AtomicU64 = AtomicU64::new(0);

/// One helper run's folder name under %TEMP%\etcher-devices: pid + clock +
/// counter make it unique across concurrent runs and processes, so a
/// result file planted ahead of time is never read back as this run's.
fn run_dir_name(pid: u32, stamp: u128, seq: u64) -> String {
    format!("run-{pid}-{stamp}-{seq}")
}

impl Runner for Elevated {
    fn run(&self, steps: &[Step]) -> Result<(), String> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let dir = std::env::temp_dir().join("etcher-devices")
            .join(run_dir_name(std::process::id(), stamp, RUN_SEQ.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let job = dir.join("job.json");
        let out = dir.join("result.json");
        // create_new: refuse to overwrite anything already at the job path,
        // and clear the result path before the elevated helper starts.
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&job).map_err(|e| e.to_string())?;
        {
            use std::io::Write as _;
            f.write_all(serde_json::to_string(steps).map_err(|e| e.to_string())?.as_bytes()).map_err(|e| e.to_string())?;
        }
        drop(f);
        let _ = std::fs::remove_file(&out);
        let started = run_helper(&format!("batch --job {} --out {}", quote(&job), quote(&out)), HELPER_TIMEOUT_MS);
        let result: Option<Value> = std::fs::read_to_string(&out).ok().and_then(|t| serde_json::from_str(&t).ok());
        let _ = std::fs::remove_dir_all(&dir);
        match result {
            Some(r) if r["ok"] == json!(true) => Ok(()),
            Some(r) => Err(r["error"].as_str().unwrap_or("The device helper failed").to_string()),
            None => Err(match started {
                Err(e) => format!("The device helper did not finish ({e})"),
                Ok(()) => "The device helper left no result".to_string(),
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// The API the server exposes.
// ---------------------------------------------------------------------------

type Api = Result<Value, (u16, String)>;

fn driver_missing() -> (u16, String) {
    if disabled() {
        return (409, VDEV_DISABLED.into());
    }
    (409, "The Etcher driver isn't installed".into())
}

fn fail(e: String) -> (u16, String) {
    (400, e)
}

fn kind_of(b: &Value) -> Result<Kind, (u16, String)> {
    match b["kind"].as_str().unwrap_or("input").to_lowercase().as_str() {
        "input" | "in" | "track" => Ok(Kind::Input),
        "output" | "out" | "return" => Ok(Kind::Output),
        other => Err(fail(format!("kind must be \"input\" or \"output\", not {other:?}"))),
    }
}

fn track_of(b: &Value) -> Result<String, (u16, String)> {
    let t = b["track"].as_str().unwrap_or("").trim();
    if t.is_empty() || t.len() > 64 {
        return Err(fail("track is needed".into()));
    }
    Ok(t.to_string())
}

/// Route values keep the pool key, so changing a Windows label never breaks a session.
pub fn resolve(key: &str, kind: Kind) -> Result<VEndpoint, String> {
    let store = Store::load(&store_path());
    let routing_error = || "This Etcher device is no longer available".to_string();
    let a = store.assigned.get(key).filter(|a| a.kind == kind).ok_or_else(routing_error)?;
    let eps = list()?;
    let e = eps.into_iter().find(|e| e.id == a.endpoint && e.state == DEVICE_STATE_ACTIVE.0).ok_or_else(routing_error)?;
    if e.slot != Some(Slot { kind, n: a.n }) {
        return Err(routing_error());
    }
    Ok(e)
}

fn api_key(b: &Value, track: &str) -> Result<String, (u16, String)> {
    match b["side"].as_str() {
        Some("from") => Ok(format!("{track}:from")),
        Some("to") => Ok(format!("{track}:to")),
        None => Ok(track.to_string()),
        _ => Err(fail("side must be from or to".into())),
    }
}

/// GET /app/vdev
pub fn api_view() -> Api {
    if disabled() {
        return Ok(json!({ "driver": false, "endpoints": [], "assigned": {} }));
    }
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let eps = list().unwrap_or_default();
    let store = Store::load(&store_path());
    Ok(json!({
        "driver": !eps.is_empty(),
        "endpoints": eps,
        "assigned": store.assigned,
    }))
}

/// POST /app/vdev/attach {track, kind: "input"|"output", name?}. `track_name`
/// supplies the track's own name when the body has none.
pub fn api_attach(b: Value, track_name: impl Fn(&str) -> Option<String>) -> Api {
    let track = track_of(&b)?;
    let kind = kind_of(&b)?;
    if matches!((b["side"].as_str(), kind), (Some("from"), Kind::Input) | (Some("to"), Kind::Output)) {
        return Err(fail("This kind of device goes on the other side of the track".into()));
    }
    let key = api_key(&b, &track)?;
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let eps = list().map_err(fail)?;
    if eps.is_empty() {
        return Err(driver_missing());
    }
    let name = b["name"].as_str().map(str::to_string).or_else(|| track_name(&track)).unwrap_or_else(|| track.clone());
    let a = attach(&store_path(), &eps, &Elevated, &key, kind, &name, b["icon"].as_str()).map_err(fail)?;
    Ok(json!({ "ok": true, "track": track, "key": key, "assignment": a }))
}

/// POST /app/vdev/edit {track, side?, name?, icon?}: icon is a key like "mmres:3004".
pub fn api_edit(b: Value) -> Api {
    let track = track_of(&b)?;
    let key = api_key(&b, &track)?;
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let eps = list().map_err(fail)?;
    if eps.is_empty() {
        return Err(driver_missing());
    }
    let a = edit(&store_path(), &eps, &Elevated, &key, b["name"].as_str(), b["icon"].as_str()).map_err(fail)?;
    Ok(json!({ "ok": true, "track": track, "key": key, "assignment": a }))
}

/// GET /app/vdev/icon?i=mmres:3004 -> an .ico file.
pub fn api_icon(key: &str) -> Result<Vec<u8>, (u16, String)> {
    icon_file(key).map_err(|e| (404, e))
}

/// POST /app/vdev/detach {track}
pub fn api_detach(b: Value) -> Api {
    // An absent driver normally lets Detach discard a stored assignment.
    // Isolation must preserve the store even if it contains old assignments.
    if disabled() {
        return Err(driver_missing());
    }
    let track = track_of(&b)?;
    let key = api_key(&b, &track)?;
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let eps = list().map_err(fail)?;
    if eps.is_empty() && Store::load(&store_path()).assigned.contains_key(&key) {
        // Driver gone: drop the claim, nothing to undo.
        let mut s = Store::load(&store_path());
        s.assigned.remove(&key);
        s.save(&store_path()).map_err(fail)?;
        return Ok(json!({ "ok": true, "track": track, "removed": true }));
    }
    if eps.is_empty() {
        return Err(driver_missing());
    }
    let removed = detach(&store_path(), &eps, &Elevated, &key).map_err(fail)?;
    Ok(json!({ "ok": true, "track": track, "removed": removed }))
}

/// POST /app/vdev/rename {track, name}
pub fn api_rename(b: Value) -> Api {
    let track = track_of(&b)?;
    let key = api_key(&b, &track)?;
    let name = b["name"].as_str().unwrap_or("").to_string();
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let eps = list().map_err(fail)?;
    if eps.is_empty() {
        return Err(driver_missing());
    }
    let a = rename(&store_path(), &eps, &Elevated, &key, &name).map_err(fail)?;
    Ok(json!({ "ok": true, "track": track, "key": key, "assignment": a }))
}

/// POST /app/vdev/tidy: hide every unowned Etcher device. `live` is every
/// track and return id in the set now; a claim for any other track is dropped.
pub fn api_tidy(live: &[String]) -> Api {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let eps = list().map_err(fail)?;
    if eps.is_empty() {
        return Err(driver_missing());
    }
    let n = tidy(&store_path(), &eps, &Elevated, live).map_err(fail)?;
    Ok(json!({ "ok": true, "changes": n }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn ep(id: &str, desc: &str, device: &str, dir: &str, enabled: bool) -> VEndpoint {
        VEndpoint {
            id: id.into(),
            name: format!("{desc} ({device})"),
            desc: desc.into(),
            device: device.into(),
            direction: dir.into(),
            enabled,
            state: if enabled { 1 } else { 2 },
            slot: parse_slot(desc),
        }
    }

    /// The driver's 32 endpoints, all shown, plus things we must never touch.
    fn pool() -> Vec<VEndpoint> {
        let mut v = Vec::new();
        for n in 1..=16 {
            v.push(ep(&format!("in{n}"), &format!("Etcher Virtual Input {n}"), DEVICE, "capture", true));
            v.push(ep(&format!("out{n}"), &format!("Etcher Virtual Output {n}"), DEVICE, "render", true));
        }
        v.push(ep("vb1", "VoiceMeeter Input", "VB-Audio Matrix VAIO", "render", true));
        v.push(ep("vb2", "Etcher Virtual Input 1", "VB-Audio Matrix VAIO", "capture", true));
        v.push(ep("spk", "Speakers", "Realtek High Definition Audio", "render", true));
        v
    }

    #[derive(Default)]
    struct Fake {
        seen: RefCell<Vec<Step>>,
        fail: bool,
    }
    impl Runner for Fake {
        fn run(&self, steps: &[Step]) -> Result<(), String> {
            if self.fail {
                return Err("boom".into());
            }
            self.seen.borrow_mut().extend_from_slice(steps);
            Ok(())
        }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("etcher-vdev-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join("devices.json")
    }

    const MIC: &str = "%windir%\\system32\\mmres.dll,-3014";

    #[test]
    fn isolated_process_cannot_manage_virtual_devices() {
        use std::os::windows::process::CommandExt;
        use windows::Win32::System::Threading::CREATE_NO_WINDOW;

        let appdata = tmp("isolated-process");
        let appdata = appdata.parent().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "vdev::tests::isolated_process_child"])
            .env(DISABLE_VDEV, "1")
            .env("APPDATA", appdata)
            .env("ETCHER_DEVICES_EXE", appdata.join("missing-helper.exe"))
            .creation_flags(CREATE_NO_WINDOW.0)
            .output()
            .unwrap();
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr),
        );
    }

    #[test]
    #[ignore = "runs in the isolated child process"]
    fn isolated_process_child() {
        assert!(disabled());
        let path = store_path();
        attach(&path, &pool(), &Fake::default(), "track", Kind::Input, "Track", None).unwrap();
        let before = std::fs::read(&path).unwrap();
        let denied = (409, VDEV_DISABLED.to_string());
        let body = json!({ "track": "track", "name": "Changed" });
        assert_eq!(api_view().unwrap(), json!({ "driver": false, "endpoints": [], "assigned": {} }));
        assert_eq!(api_attach(body.clone(), |_| None), Err(denied.clone()));
        assert_eq!(api_edit(body.clone()), Err(denied.clone()));
        assert_eq!(api_detach(body.clone()), Err(denied.clone()));
        assert_eq!(api_rename(body), Err(denied.clone()));
        assert_eq!(api_tidy(&[]), Err(denied));
        assert!(list().unwrap().is_empty());
        assert_eq!(exec_step(&Step::Show { id: "placeholder".into() }), Err(VDEV_DISABLED.into()));
        assert_eq!(run_helper("list", 0), Err(VDEV_DISABLED.into()));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn slot_names_round_trip() {
        let s = parse_slot("Etcher Virtual Output 2").unwrap();
        assert_eq!(s, Slot { kind: Kind::Output, n: 2 });
        assert_eq!(canonical(s), "Etcher Virtual Output 2");
        assert_eq!(parse_slot("Etcher Feed 8"), Some(Slot { kind: Kind::Feed, n: 8 }));
        assert_eq!(parse_slot("Music"), None);
        assert_eq!(parse_slot("Etcher Virtual Input"), None);
        assert_eq!(slot_from_link("topologyetcherout6"), Some(Slot { kind: Kind::Output, n: 6 }));
        assert_eq!(slot_from_link("topologyetcherin16"), Some(Slot { kind: Kind::Input, n: 16 }));
        assert_eq!(slot_from_link("topologyrealtek1"), None);
    }

    #[test]
    fn icons_only_from_windows_own_files() {
        assert_eq!(icon_path("mmres:3004").unwrap(), "%windir%\\system32\\mmres.dll,-3004");
        assert_eq!(icon_path("DDORES:2207").unwrap(), "%windir%\\system32\\ddores.dll,-2207");
        assert_eq!(icon_path("shell32:3"), None);
        assert_eq!(icon_path("..\\evil:3"), None);
        assert_eq!(icon_path("mmres:0"), None);
        assert_eq!(icon_path("mmres:abc"), None);
        assert_eq!(icon_key(MIC).unwrap(), "mmres:3014");
        assert_eq!(icon_key("C:\\evil.dll,-1"), None);
        assert_eq!(default_icon(Kind::Input, "Desktop Input"), "ddores:2102");
        assert_eq!(default_icon(Kind::Output, "Discord Output"), "mmres:3015");
        assert_eq!(default_icon(Kind::Input, "Strip 4"), "mmres:3014");
        assert_eq!(default_icon(Kind::Output, "Strip 4"), "mmres:3004");
    }

    #[test]
    fn guard_refuses_other_devices() {
        let eps = pool();
        assert!(guard(by_id(&eps, "in1").unwrap()).is_ok());
        for id in ["vb1", "vb2", "spk"] {
            let e = guard(by_id(&eps, id).unwrap()).unwrap_err();
            assert!(e.starts_with("Refused"), "{e}");
        }
    }

    #[test]
    fn pick_takes_lowest_free_and_never_other_devices() {
        let eps = pool();
        let store = Store::default();
        assert_eq!(pick(&eps, &store, Kind::Input).unwrap().id, "in1");
        assert_eq!(pick(&eps, &store, Kind::Output).unwrap().id, "out1");
        assert!(pick(&eps, &store, Kind::Feed).is_err());
        let foreign: Vec<_> = eps.iter().filter(|e| e.device != DEVICE).cloned().collect();
        assert_eq!(pick(&foreign, &store, Kind::Input).unwrap_err(), "The Etcher driver isn't installed");
    }

    #[test]
    fn no_double_use_and_detach_frees() {
        let eps = pool();
        let path = tmp("double");
        let r = Fake::default();
        let a = attach(&path, &eps, &r, "t1", Kind::Input, "Music", None).unwrap();
        let b = attach(&path, &eps, &r, "t2", Kind::Input, "Game", None).unwrap();
        assert_eq!((a.n, b.n), (1, 2));
        assert_ne!(a.endpoint, b.endpoint);
        assert_eq!(attach(&path, &eps, &r, "t1", Kind::Input, "Music", None).unwrap().n, 1);
        assert!(attach(&path, &eps, &r, "t1", Kind::Output, "Music", None).is_err());
        assert!(detach(&path, &eps, &r, "t1").unwrap());
        let c = attach(&path, &eps, &r, "t3", Kind::Input, "Chat", None).unwrap();
        assert_eq!(c.n, 1);
        assert!(!detach(&path, &eps, &r, "nobody").unwrap());
        let o = attach(&path, &eps, &r, "r1", Kind::Output, "Voice", None).unwrap();
        assert_eq!((o.kind, o.n, o.endpoint.as_str()), (Kind::Output, 1, "out1"));
    }

    #[test]
    fn pool_runs_out_cleanly() {
        let eps = pool();
        let path = tmp("full");
        let r = Fake::default();
        for i in 0..16 {
            attach(&path, &eps, &r, &format!("r{i}"), Kind::Output, "x", None).unwrap();
        }
        let e = attach(&path, &eps, &r, "r16", Kind::Output, "x", None).unwrap_err();
        assert!(e.contains("in use"), "{e}");
        assert_eq!(Store::load(&path).assigned.len(), 16);
    }

    #[test]
    fn attach_shows_names_and_pictures_ours_only() {
        let eps = pool();
        let path = tmp("steps");
        let r = Fake::default();
        let a = attach(&path, &eps, &r, "t1", Kind::Input, "Music", Some("mmres:3014")).unwrap();
        assert_eq!(a.icon.as_deref(), Some(MIC));
        assert_eq!(
            *r.seen.borrow(),
            vec![
                Step::Show { id: "in1".into() },
                Step::Rename { id: "in1".into(), name: "Music".into() },
                Step::Icon { id: "in1".into(), icon: MIC.into() },
            ]
        );
        // A picture from anywhere else falls back to the guess from the name.
        let b = attach(&path, &eps, &r, "t2", Kind::Input, "Game", Some("C:\\x.dll:1")).unwrap();
        assert_eq!(b.icon.as_deref(), Some("%windir%\\system32\\ddores.dll,-2207"));
        assert!(r.seen.borrow().iter().all(|s| !s.id().starts_with("vb") && s.id() != "spk"));
    }

    #[test]
    fn detach_restores_names_then_hides() {
        let eps = pool();
        let path = tmp("detach");
        let r = Fake::default();
        attach(&path, &eps, &r, "t1", Kind::Input, "Music", None).unwrap();
        r.seen.borrow_mut().clear();
        detach(&path, &eps, &r, "t1").unwrap();
        assert_eq!(
            *r.seen.borrow(),
            vec![Step::Rename { id: "in1".into(), name: "Etcher Virtual Input 1".into() }, Step::Hide { id: "in1".into() }]
        );
        assert!(Store::load(&path).assigned.is_empty());
    }

    #[test]
    fn failed_helper_changes_nothing() {
        let eps = pool();
        let path = tmp("fail");
        let bad = Fake { fail: true, ..Default::default() };
        assert!(attach(&path, &eps, &bad, "t1", Kind::Input, "Music", None).is_err());
        assert!(Store::load(&path).assigned.is_empty());
        let ok = Fake::default();
        attach(&path, &eps, &ok, "t1", Kind::Input, "Music", None).unwrap();
        assert!(rename(&path, &eps, &bad, "t1", "Other").is_err());
        assert_eq!(Store::load(&path).assigned["t1"].name, "Music");
        assert!(edit(&path, &eps, &bad, "t1", None, Some("mmres:3011")).is_err());
        assert_eq!(Store::load(&path).assigned["t1"].icon.as_deref(), Some("%windir%\\system32\\ddores.dll,-2308"));
        assert!(detach(&path, &eps, &bad, "t1").is_err());
        assert!(Store::load(&path).assigned.contains_key("t1"));
    }

    #[test]
    fn edit_changes_name_and_picture_in_one_go() {
        let eps = pool();
        let path = tmp("rename");
        let r = Fake::default();
        attach(&path, &eps, &r, "t1", Kind::Input, "Music", None).unwrap();
        r.seen.borrow_mut().clear();
        let a = rename(&path, &eps, &r, "t1", "  Spotify\u{7} ").unwrap();
        assert_eq!(a.name, "Spotify");
        assert_eq!(a.original, "Etcher Virtual Input 1");
        assert_eq!(*r.seen.borrow(), vec![Step::Rename { id: "in1".into(), name: "Spotify".into() }]);
        r.seen.borrow_mut().clear();
        let a = edit(&path, &eps, &r, "t1", Some("Chat"), Some("mmres:3015")).unwrap();
        assert_eq!(a.icon.as_deref(), Some("%windir%\\system32\\mmres.dll,-3015"));
        assert_eq!(r.seen.borrow().len(), 2);
        // Nothing changed: no helper run.
        r.seen.borrow_mut().clear();
        edit(&path, &eps, &r, "t1", Some("Chat"), Some("mmres:3015")).unwrap();
        assert!(r.seen.borrow().is_empty());
        assert!(edit(&path, &eps, &r, "t1", None, Some("shell32:1")).is_err());
        assert!(rename(&path, &eps, &r, "t1", "   ").is_err());
        assert!(rename(&path, &eps, &r, "ghost", "x").is_err());
    }

    #[test]
    fn a_foreign_endpoint_in_the_store_is_still_refused() {
        let eps = pool();
        let path = tmp("evil");
        let mut s = Store::default();
        s.assigned.insert("t1".into(), Assignment { kind: Kind::Output, n: 1, endpoint: "vb1".into(), original: "x".into(), name: "x".into(), icon: None });
        s.save(&path).unwrap();
        let r = Fake::default();
        assert!(detach(&path, &eps, &r, "t1").unwrap_err().starts_with("Refused"));
        assert!(rename(&path, &eps, &r, "t1", "new").unwrap_err().starts_with("Refused"));
        assert!(r.seen.borrow().is_empty());
    }

    #[test]
    fn old_devices_json_with_feeds_still_loads() {
        let path = tmp("old");
        std::fs::write(&path, r#"{"assigned":{"desktop:to":{"kind":"input","n":1,"endpoint":"old-in1","feed":"old-feed1","original":"Etcher Virtual Input 1","feed_original":"Etcher Feed 1","name":"Desktop Input"}}}"#).unwrap();
        let s = Store::load(&path);
        assert_eq!(s.assigned["desktop:to"].name, "Desktop Input");
        assert_eq!(s.assigned["desktop:to"].icon, None);
    }

    #[test]
    fn repair_moves_tracks_onto_the_new_endpoints() {
        let eps = pool();
        let mut s = Store::default();
        s.assigned.insert("desktop:to".into(), Assignment { kind: Kind::Input, n: 3, endpoint: "gone".into(), original: "Etcher Virtual Input 3".into(), name: "Desktop Input".into(), icon: None });
        let (steps, fixed) = repair_steps(&eps, &s);
        assert_eq!(fixed.assigned["desktop:to"].endpoint, "in3");
        assert_eq!(fixed.assigned["desktop:to"].icon.as_deref(), Some("%windir%\\system32\\ddores.dll,-2102"));
        assert_eq!(
            steps,
            vec![
                Step::Rename { id: "in3".into(), name: "Desktop Input".into() },
                Step::Icon { id: "in3".into(), icon: "%windir%\\system32\\ddores.dll,-2102".into() },
            ]
        );
        // tidy then hides every other pool endpoint but never the repaired one.
        let hide = tidy_steps(&eps, &fixed);
        assert!(!hide.iter().any(|s| s.id() == "in3"));
        assert_eq!(hide.iter().filter(|s| matches!(s, Step::Hide { .. })).count(), 31);
    }

    #[test]
    fn tidy_drops_claims_for_tracks_that_are_gone() {
        let mut s = Store::default();
        let a = |n: u8, kind: Kind| Assignment { kind, n, endpoint: format!("in{n}"), original: format!("Etcher Virtual Input {n}"), name: "Old".into(), icon: None };
        s.assigned.insert("live".into(), a(1, Kind::Input));
        s.assigned.insert("gone".into(), a(2, Kind::Input));
        s.assigned.insert("gone:from".into(), a(3, Kind::Input));
        s.assigned.insert("gone:to".into(), a(4, Kind::Input));
        forget_gone(&mut s, &["live".to_string()]);
        assert_eq!(s.assigned.keys().map(String::as_str).collect::<Vec<_>>(), vec!["live"]);
    }

    #[test]
    fn tidy_hides_unowned_and_never_foreign() {
        let mut eps = pool();
        eps[2].desc = "Speakers".into();
        let path = tmp("tidy");
        let r = Fake::default();
        attach(&path, &eps, &r, "t1", Kind::Input, "Music", None).unwrap();
        let steps = tidy_steps(&eps, &Store::load(&path));
        assert!(steps.iter().all(|s| !matches!(s.id(), "in1" | "vb1" | "vb2" | "spk")));
        assert!(steps.contains(&Step::Hide { id: "in2".into() }));
        assert!(steps.contains(&Step::Rename { id: "in2".into(), name: "Etcher Virtual Input 2".into() }));
        // 32 pool endpoints, 1 owned: 31 hides, 1 rename.
        assert_eq!(steps.len(), 32);
    }

    #[test]
    fn broken_store_is_refused_and_never_overwritten() {
        let eps = pool();
        let path = tmp("broken");
        std::fs::write(&path, "{not json").unwrap();
        let r = Fake::default();
        let e = attach(&path, &eps, &r, "t1", Kind::Input, "Music", None).unwrap_err();
        assert!(e.contains("could not be read"), "{e}");
        assert!(detach(&path, &eps, &r, "t1").unwrap_err().contains("could not be read"));
        assert!(edit(&path, &eps, &r, "t1", Some("Music"), None).unwrap_err().contains("could not be read"));
        assert!(rename(&path, &eps, &r, "t1", "Music").unwrap_err().contains("could not be read"));
        assert!(tidy(&path, &eps, &r, &[]).unwrap_err().contains("could not be read"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{not json");
        assert!(r.seen.borrow().is_empty());
    }

    #[test]
    fn repair_finds_a_disabled_renamed_endpoint_by_id() {
        let mut eps = pool();
        let e = eps.iter_mut().find(|e| e.id == "in3").unwrap();
        e.desc = "Desktop Input".into();
        e.slot = None;
        e.enabled = false;
        e.state = 2;
        let mut s = Store::default();
        s.assigned.insert("desktop:to".into(), Assignment { kind: Kind::Input, n: 3, endpoint: "in3".into(), original: "Etcher Virtual Input 3".into(), name: "Desktop Input".into(), icon: None });
        let (steps, fixed) = repair_steps(&eps, &s);
        assert_eq!(fixed.assigned["desktop:to"].endpoint, "in3");
        assert!(steps.contains(&Step::Show { id: "in3".into() }), "{steps:?}");
    }

    #[test]
    fn canonical_slot_names_are_not_track_names() {
        let eps = pool();
        let path = tmp("canonical");
        let r = Fake::default();
        let e = attach(&path, &eps, &r, "t1", Kind::Input, "Etcher Virtual Input 2", None).unwrap_err();
        assert!(e.contains("different name"), "{e}");
        assert!(Store::load(&path).assigned.is_empty());
        assert!(r.seen.borrow().is_empty());
        attach(&path, &eps, &r, "t1", Kind::Input, "Music", None).unwrap();
        let e = rename(&path, &eps, &r, "t1", "Etcher Feed 1").unwrap_err();
        assert!(e.contains("different name"), "{e}");
        assert_eq!(Store::load(&path).assigned["t1"].name, "Music");
    }

    #[test]
    fn helper_run_folders_never_collide() {
        assert_ne!(run_dir_name(1, 2, 3), run_dir_name(1, 2, 4));
        assert_ne!(run_dir_name(1, 2, 3), run_dir_name(9, 2, 3));
        assert_ne!(run_dir_name(1, 2, 3), run_dir_name(1, 7, 3));
    }
}
