//! WASAPI plumbing (shared mode, and exclusive mode for playing devices when set) for the router: endpoint enumeration, whole-device
//! loopback capture, per-process loopback capture, and rendering.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use windows::core::{implement, Error, GUID, HRESULT, Interface, Result};
use windows::Win32::Devices::FunctionDiscovery::{PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IAudioRenderClient, IDeviceTopology, IMMDevice, IMMDeviceCollection,
    IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED,
    AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED, WAVEFORMATEXTENSIBLE,
    WAVEFORMATEXTENSIBLE_0, AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, EDataFlow,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, DEVICE_STATE_ACTIVE, WAVEFORMATEX, eCapture, eConsole,
    eRender,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemAlloc, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
    STGM_READ, STGM_READWRITE,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

/// VT_BLOB, numeric value from wtypes.h (the bindings keep only the common
/// variant constants, so the blob shape is built by hand).
const VT_BLOB: u16 = 65;
const VT_LPWSTR: u16 = 31;
/// Capture buffer in ms, set from the latency setting (20 by default).
/// The render side holds three times that, so a late wake-up never starves
/// the device; the router only writes what it has, so real delay stays near
/// the capture packet size.
static LATENCY_MS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(20);

pub fn set_latency_ms(ms: u32) {
    LATENCY_MS.store(ms.clamp(3, 100), std::sync::atomic::Ordering::Relaxed);
}

pub fn latency_ms() -> u32 {
    LATENCY_MS.load(std::sync::atomic::Ordering::Relaxed)
}

/// The exclusive mode setting: real Windows playing devices are opened for
/// Etcher alone, with no Windows mixer in between.
static EXCLUSIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Devices that said no to exclusive mode since it was last switched, and why.
static REFUSED: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

pub fn set_exclusive(on: bool) {
    if EXCLUSIVE.swap(on, std::sync::atomic::Ordering::Relaxed) != on {
        REFUSED.lock().unwrap().clear();
    }
}

pub fn exclusive() -> bool {
    EXCLUSIVE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Every device that refused exclusive mode, with the reason, newest last.
pub fn exclusive_refusals() -> Vec<(String, String)> {
    REFUSED.lock().unwrap().clone()
}

fn refused(device: &str, why: &str) {
    let mut r = REFUSED.lock().unwrap();
    r.retain(|(d, _)| d != device);
    r.push((device.to_string(), why.to_string()));
}

fn buf_capture() -> i64 {
    latency_ms() as i64 * 10_000
}

fn buf_render() -> i64 {
    buf_capture() * 3
}

pub fn init_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Render,
    Capture,
}

fn to_flow(f: Flow) -> EDataFlow {
    match f {
        Flow::Render => eRender,
        Flow::Capture => eCapture,
    }
}

#[derive(Clone, Debug)]
pub struct Endpoint {
    pub id: String,
    pub name: String,
    pub flow: Flow,
    pub is_default: bool,
}

pub fn endpoints() -> Result<Vec<Endpoint>> {
    init_com();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let mut out = Vec::new();
        for (flow, f) in [(eRender, Flow::Render), (eCapture, Flow::Capture)] {
            let coll: IMMDeviceCollection = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
            let default_id = match en.GetDefaultAudioEndpoint(flow, eConsole) {
                Ok(d) => device_id(&d).ok(),
                Err(_) => None,
            };
            let n = coll.GetCount()?;
            for i in 0..n {
                // One broken endpoint is skipped, not fatal to the whole list.
                let Ok(dev) = coll.Item(i) else { continue };
                let Ok(id) = device_id(&dev) else { continue };
                let Ok(name) = device_name(&dev) else { continue };
                let is_default = default_id.as_deref() == Some(id.as_str());
                out.push(Endpoint { id, name, flow: f, is_default });
            }
        }
        Ok(out)
    }
}

/// Which candidate a device query lands on. An exact name beats a
/// substring; a query hitting more than one endpoint is ambiguous and the
/// caller is told every candidate instead of silently getting the first.
enum Pick {
    Found(usize),
    Ambiguous(Vec<String>),
    NotFound,
}

fn pick_endpoint(names: &[String], query: &str) -> Pick {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Pick::NotFound;
    }
    let hits: Vec<usize> = names.iter().enumerate().filter(|(_, n)| n.trim().to_lowercase() == q).map(|(i, _)| i).collect();
    let hits = if hits.is_empty() {
        names.iter().enumerate().filter(|(_, n)| n.to_lowercase().contains(&q)).map(|(i, _)| i).collect()
    } else {
        hits
    };
    match hits.as_slice() {
        [only] => Pick::Found(*only),
        [] => Pick::NotFound,
        many => Pick::Ambiguous(many.iter().map(|i| names[*i].clone()).collect()),
    }
}

pub fn find_device(name: &str, flow: Flow) -> Result<(Endpoint, IMMDevice)> {
    init_com();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let coll: IMMDeviceCollection = en.EnumAudioEndpoints(to_flow(flow), DEVICE_STATE_ACTIVE)?;
        let default_id = match en.GetDefaultAudioEndpoint(to_flow(flow), eConsole) {
            Ok(d) => device_id(&d).ok(),
            Err(_) => None,
        };
        let n = coll.GetCount()?;
        // Usable endpoints as (collection index, endpoint id, friendly name).
        // A broken endpoint is skipped rather than failing the whole lookup.
        let mut usable: Vec<(u32, String, String)> = Vec::new();
        for i in 0..n {
            let Ok(dev) = coll.Item(i) else { continue };
            let Ok(id) = device_id(&dev) else { continue };
            let Ok(ep_name) = device_name(&dev) else { continue };
            usable.push((i, id, ep_name));
        }
        // An exact endpoint id is the strongest identity there is: it wins
        // over every name, however many devices share that name.
        if let Some(pos) = usable.iter().position(|(_, id, _)| id.eq_ignore_ascii_case(name.trim())) {
            let (i, id, ep_name) = usable[pos].clone();
            let dev = coll.Item(i)?;
            let ep = Endpoint {
                is_default: default_id.as_deref() == Some(id.as_str()),
                id,
                name: ep_name,
                flow,
            };
            return Ok((ep, dev));
        }
        let names: Vec<String> = usable.iter().map(|(_, _, n)| n.clone()).collect();
        match pick_endpoint(&names, name) {
            Pick::Found(pos) => {
                let (i, _, ep_name) = usable[pos].clone();
                let dev = coll.Item(i)?;
                let id = device_id(&dev)?;
                let ep = Endpoint {
                    is_default: default_id.as_deref() == Some(id.as_str()),
                    id,
                    name: ep_name,
                    flow,
                };
                return Ok((ep, dev));
            }
            Pick::Ambiguous(cands) => {
                // Name the candidates with their ids in brackets: two
                // devices can share one friendly name, so names alone
                // would not tell the caller which is which.
                let list: Vec<String> = usable.iter()
                    .filter(|(_, _, n)| cands.contains(n))
                    .map(|(_, id, n)| format!("{n} [{id}]"))
                    .collect();
                return Err(Error::new(
                    HRESULT(0x80004005u32 as i32),
                    format!("{name:?} matches more than one {flow:?} device: {}. Pick by the exact endpoint id in brackets.", list.join(", ")),
                ));
            }
            Pick::NotFound => {}
        }
        // Windows names every Etcher speaker "Speakers" until the installer
        // renames it, so fall back to the driver's own link name.
        if let Some(want) = etcher_link_for(name) {
            for i in 0..n {
                let Ok(dev) = coll.Item(i) else { continue };
                if topology_link(&dev).as_deref() == Some(want.as_str()) {
                    let Ok(id) = device_id(&dev) else { continue };
                    let Ok(ep_name) = device_name(&dev) else { continue };
                    let ep = Endpoint {
                        is_default: default_id.as_deref() == Some(id.as_str()),
                        id,
                        name: ep_name,
                        flow,
                    };
                    return Ok((ep, dev));
                }
            }
        }
        Err(Error::new(
            HRESULT(0x80070002u32 as i32),
            format!("no {flow:?} endpoint matching {name:?}"),
        ))
    }
}

/// Look a device up by its (stable) endpoint id: the identity a session
/// should persist instead of a name two devices can share.
pub fn find_device_by_id(id: &str, flow: Flow) -> Result<(Endpoint, IMMDevice)> {
    init_com();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        let dev = en.GetDevice(windows::core::PCWSTR(wide.as_ptr()))?;
        let default_id = match en.GetDefaultAudioEndpoint(to_flow(flow), eConsole) {
            Ok(d) => device_id(&d).ok(),
            Err(_) => None,
        };
        let ep_id = device_id(&dev)?;
        let ep = Endpoint {
            is_default: default_id.as_deref() == Some(ep_id.as_str()),
            id: ep_id,
            name: device_name(&dev)?,
            flow,
        };
        Ok((ep, dev))
    }
}

pub fn default_device(flow: Flow) -> Result<(Endpoint, IMMDevice)> {
    init_com();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = en.GetDefaultAudioEndpoint(to_flow(flow), eConsole)?;
        let ep = Endpoint {
            id: device_id(&dev)?,
            name: device_name(&dev)?,
            flow,
            is_default: true,
        };
        Ok((ep, dev))
    }
}

unsafe fn device_id(dev: &IMMDevice) -> Result<String> {
    let id = dev.GetId()?;
    Ok(id.to_string().unwrap_or_default())
}

unsafe fn device_name(dev: &IMMDevice) -> Result<String> {
    let store = dev.OpenPropertyStore(STGM_READ)?;
    let pv = store.GetValue(&PKEY_Device_FriendlyName)?;
    let bstr = windows::core::BSTR::try_from(&pv)?;
    Ok(bstr.to_string())
}

/// The driver filter an endpoint hangs off, lowercased, like
/// "topologyetcherfeed3". None when the endpoint has no topology.
unsafe fn topology_link(dev: &IMMDevice) -> Option<String> {
    let topo: IDeviceTopology = dev.Activate(CLSCTX_ALL, None).ok()?;
    let conn = topo.GetConnector(0).ok()?;
    let p = conn.GetDeviceIdConnectedTo().ok()?;
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s.rsplit('\\').next().map(str::to_lowercase)
}

/// "Etcher Feed 3" -> "topologyetcherfeed3", and the same for
/// "Etcher Virtual Output N" and "Etcher Virtual Input N".
fn etcher_link_for(name: &str) -> Option<String> {
    let n = name.trim().to_lowercase();
    for (prefix, link) in [
        ("etcher feed ", "topologyetcherfeed"),
        ("etcher virtual output ", "topologyetcherout"),
        ("etcher virtual input ", "topologyetcherin"),
    ] {
        if let Some(rest) = n.strip_prefix(prefix) {
            let num: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if !num.is_empty() {
                return Some(format!("{link}{num}"));
            }
        }
    }
    None
}

/// The other way round: "topologyetcherout2" -> "Etcher Virtual Output 2".
fn etcher_name_for(link: &str) -> Option<String> {
    for (prefix, label) in [
        ("topologyetcherfeed", "Etcher Feed"),
        ("topologyetcherout", "Etcher Virtual Output"),
        ("topologyetcherin", "Etcher Virtual Input"),
    ] {
        if let Some(num) = link.strip_prefix(prefix) {
            if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                return Some(format!("{label} {num}"));
            }
        }
    }
    None
}

/// Give every Etcher endpoint its proper name (needs admin). Returns
/// (new name, what happened) per endpoint found. `keep` says which endpoint
/// ids already carry a track's own name; those are left as they are, so a
/// reinstall never wipes the names the owner chose.
pub fn name_etcher_endpoints(keep: &dyn Fn(&str) -> bool) -> Result<Vec<(String, String)>> {
    init_com();
    let mut done = Vec::new();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        for flow in [eRender, eCapture] {
            let coll: IMMDeviceCollection = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
            for i in 0..coll.GetCount()? {
                let dev = coll.Item(i)?;
                let Some(want) = topology_link(&dev).and_then(|l| etcher_name_for(&l)) else { continue };
                if device_id(&dev).is_ok_and(|id| keep(&id)) {
                    done.push((want, "in use by a track, name kept".into()));
                    continue;
                }
                let store = dev.OpenPropertyStore(STGM_READ)?;
                let now = store
                    .GetValue(&PKEY_Device_DeviceDesc)
                    .ok()
                    .and_then(|pv| windows::core::BSTR::try_from(&pv).ok())
                    .map(|b| b.to_string())
                    .unwrap_or_default();
                if now == want {
                    done.push((want, "already named".into()));
                    continue;
                }
                let r = (|| -> Result<()> {
                    let store = dev.OpenPropertyStore(STGM_READWRITE)?;
                    let pv = lpwstr_variant(&want);
                    store.SetValue(&PKEY_Device_DeviceDesc, &pv)?;
                    store.Commit()
                })();
                done.push((want, match r {
                    Ok(()) => format!("renamed from {now:?}"),
                    Err(e) => format!("rename failed: {e}"),
                }));
            }
        }
    }
    Ok(done)
}

/// A VT_LPWSTR PROPVARIANT; the string lives in task memory so the variant
/// frees it when dropped.
pub(crate) unsafe fn lpwstr_variant(s: &str) -> windows::core::PROPVARIANT {
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let mem = CoTaskMemAlloc(wide.len() * 2) as *mut u16;
    std::ptr::copy_nonoverlapping(wide.as_ptr(), mem, wide.len());
    let raw = windows_core::imp::PROPVARIANT {
        Anonymous: windows_core::imp::PROPVARIANT_0 {
            Anonymous: windows_core::imp::PROPVARIANT_0_0 {
                vt: VT_LPWSTR,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: windows_core::imp::PROPVARIANT_0_0_0 { pwszVal: mem },
            },
        },
    };
    windows::core::PROPVARIANT::from_raw(raw)
}

/// Activate an audio client on a device the raw COM way.
unsafe fn activate_client(dev: &IMMDevice) -> Result<IAudioClient> {
    dev.Activate::<IAudioClient>(CLSCTX_ALL, None)
}

/// Shared-mode Initialize on the mix format; returns the client and the
/// format pointer the caller must CoTaskMemFree once it no longer needs it.
unsafe fn init_on_mix_format(dev: &IMMDevice, flags: u32) -> Result<(IAudioClient, *mut WAVEFORMATEX)> {
    init_with_buffer(dev, flags, buf_capture())
}

/// A frame count as a buffer length in 100 ns units, the shape Initialize
/// wants when a driver asks for its own block size. 0 when either is 0.
fn aligned_buffer_100ns(frames: u32, rate: u32) -> i64 {
    if frames == 0 || rate == 0 {
        return 0;
    }
    (10_000_000f64 * frames as f64 / rate as f64 + 0.5) as i64
}

unsafe fn init_with_buffer(dev: &IMMDevice, flags: u32, buf: i64) -> Result<(IAudioClient, *mut WAVEFORMATEX)> {
    let client = activate_client(dev)?;
    let wf = client.GetMixFormat()?;
    match client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, buf, 0, wf, None) {
        Ok(()) => Ok((client, wf)),
        Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
            // Some drivers answer shared Initialize the way exclusive mode
            // already handles: the block size they want comes back from
            // GetBufferSize, and a fresh client takes the aligned length.
            let retry = (|| -> Result<IAudioClient> {
                let frames = client.GetBufferSize()?;
                let aligned = aligned_buffer_100ns(frames, (*wf).nSamplesPerSec);
                if aligned <= 0 {
                    return Err(Error::new(e.code(), e.message()));
                }
                let client = activate_client(dev)?;
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, aligned, 0, wf, None)?;
                Ok(client)
            })();
            match retry {
                Ok(client) => Ok((client, wf)),
                Err(e) => {
                    CoTaskMemFree(Some(wf.cast()));
                    Err(e)
                }
            }
        }
        Err(e) => {
            CoTaskMemFree(Some(wf.cast()));
            Err(e)
        }
    }
}

unsafe fn fmt_of(wf: *const WAVEFORMATEX) -> (u16, u32) {
    ((*wf).nChannels, (*wf).nSamplesPerSec)
}

/// The sample layout a mix format actually carries. The shared render and
/// capture paths write/read at the stride this returns, so a PCM16 or
/// 24-in-32 mix format must never be written as float (and the reverse):
/// anything else is refused instead of being reinterpreted.
unsafe fn sample_of(wf: *const WAVEFORMATEX) -> std::result::Result<Sample, String> {
    const SUBTYPE_PCM: u128 = 0x0000_0001_0000_0010_8000_00aa_0038_9b71;
    const SUBTYPE_FLOAT: u128 = 0x0000_0003_0000_0010_8000_00aa_0038_9b71;
    let (tag, bits) = ((*wf).wFormatTag, (*wf).wBitsPerSample);
    let (float, valid) = if tag == 0xFFFE {
        if (*wf).cbSize < 22 {
            return Err(format!("unsupported extensible format ({bits}-bit)"));
        }
        let ext = &*(wf as *const WAVEFORMATEXTENSIBLE);
        let valid = match ext.Samples.wValidBitsPerSample {
            0 => bits,
            v => v,
        };
        let sub = ext.SubFormat;
        if sub == GUID::from_u128(SUBTYPE_FLOAT) {
            (true, valid)
        } else if sub == GUID::from_u128(SUBTYPE_PCM) {
            (false, valid)
        } else {
            return Err(format!("unsupported extensible format ({bits}-bit)"));
        }
    } else if tag == 3 {
        (true, bits)
    } else if tag == 1 {
        (false, bits)
    } else {
        return Err(format!("unsupported sample format (tag {tag}, {bits}-bit)"));
    };
    match (float, bits) {
        (true, 32) => Ok(Sample::F32),
        (false, 32) => Ok(Sample::I32),
        (false, 16) => Ok(Sample::I16),
        _ => Err(format!("unsupported sample format ({} {bits}-bit, valid {valid})", if float { "float" } else { "PCM" })),
    }
}

struct AudioEvent(HANDLE);

impl AudioEvent {
    unsafe fn register(client: &IAudioClient) -> Result<Self> {
        let event = Self(CreateEventW(None, false, false, None)?);
        client.SetEventHandle(event.0)?;
        Ok(event)
    }
}

impl Drop for AudioEvent {
    fn drop(&mut self) {
        unsafe { let _ = CloseHandle(self.0); }
    }
}

const ETCHER_FORMAT: WAVEFORMATEX = WAVEFORMATEX {
    wFormatTag: 3, // IEEE float
    nChannels: 2,
    nSamplesPerSec: 48_000,
    nAvgBytesPerSec: 48_000 * 8,
    nBlockAlign: 8,
    wBitsPerSample: 32,
    cbSize: 0,
};

unsafe fn event_client(dev: &IMMDevice, flags: u32) -> Result<(IAudioClient, AudioEvent)> {
    let client = activate_client(dev)?;
    client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        flags | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        200_000,
        0,
        &ETCHER_FORMAT,
        None,
    )?;
    let event = AudioEvent::register(&client)?;
    Ok((client, event))
}

pub fn open_etcher_loopback(dev: &IMMDevice) -> Result<Capture> {
    unsafe {
        let (client, event) = event_client(dev, AUDCLNT_STREAMFLAGS_LOOPBACK)?;
        let cc = client.GetService()?;
        client.Start()?;
        Ok(Capture { client, cc, channels: 2, rate: 48_000, event: Some(event), sample: Sample::F32 })
    }
}

/// A running capture stream: whole-device loopback or per-process.
pub struct Capture {
    client: IAudioClient,
    cc: IAudioCaptureClient,
    pub channels: u16,
    pub rate: u32,
    event: Option<AudioEvent>,
    /// Layout of the samples in the capture buffer (from the mix format).
    sample: Sample,
}

/// Open a loopback capture of everything a render endpoint plays.
pub fn open_device_loopback(dev: &IMMDevice) -> Result<Capture> {
    init_com();
    unsafe {
        let (client, wf) = init_on_mix_format(dev, AUDCLNT_STREAMFLAGS_LOOPBACK)?;
        // The drain converts this layout to f32; a layout with no safe
        // reading is refused here instead of being reinterpreted as float.
        let sample = match sample_of(wf) {
            Ok(s) => s,
            Err(m) => {
                CoTaskMemFree(Some(wf.cast()));
                return Err(Error::new(HRESULT(0x80004005u32 as i32), m));
            }
        };
        let cc: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        let (channels, rate) = fmt_of(wf);
        CoTaskMemFree(Some(wf.cast()));
        Ok(Capture {
            client,
            cc,
            event: None,
            channels,
            rate,
            sample,
        })
    }
}

/// Open a plain capture of a recording endpoint (a mic, or the interface's
/// own loopback input), in shared mode on its mix format.
pub fn open_capture(dev: &IMMDevice) -> Result<Capture> {
    init_com();
    unsafe {
        let (client, wf) = init_on_mix_format(dev, 0)?;
        let sample = match sample_of(wf) {
            Ok(s) => s,
            Err(m) => {
                CoTaskMemFree(Some(wf.cast()));
                return Err(Error::new(HRESULT(0x80004005u32 as i32), m));
            }
        };
        let cc: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        let (channels, rate) = fmt_of(wf);
        CoTaskMemFree(Some(wf.cast()));
        Ok(Capture {
            client,
            cc,
            event: None,
            channels,
            rate,
            sample,
        })
    }
}

/// The shared-mode mix format of an endpoint: (channels, sample rate).
pub fn mix_format(dev: &IMMDevice) -> Result<(u16, u32)> {
    unsafe {
        let client = activate_client(dev)?;
        let wf = client.GetMixFormat()?;
        let f = fmt_of(wf);
        CoTaskMemFree(Some(wf.cast()));
        Ok(f)
    }
}

/// Every active endpoint with its live device handle, for callers that need
/// more than the name (formats, volume, sessions).
pub fn devices() -> Result<Vec<(Endpoint, IMMDevice)>> {
    init_com();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let mut out = Vec::new();
        for (flow, f) in [(eRender, Flow::Render), (eCapture, Flow::Capture)] {
            let coll: IMMDeviceCollection = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
            let default_id = match en.GetDefaultAudioEndpoint(flow, eConsole) {
                Ok(d) => device_id(&d).ok(),
                Err(_) => None,
            };
            for i in 0..coll.GetCount()? {
                let Ok(dev) = coll.Item(i) else { continue };
                let Ok(id) = device_id(&dev) else { continue };
                let Ok(name) = device_name(&dev) else { continue };
                let ep = Endpoint {
                    is_default: default_id.as_deref() == Some(id.as_str()),
                    id,
                    name,
                    flow: f,
                };
                out.push((ep, dev));
            }
        }
        Ok(out)
    }
}

/// Look a device up by its endpoint id.
pub fn device_by_id(id: &str) -> Result<IMMDevice> {
    init_com();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        en.GetDevice(windows::core::PCWSTR(wide.as_ptr()))
    }
}

/// Label a WASAPI failure with the step that produced it.
fn label(e: Error, step: &str) -> Error {
    Error::new(e.code(), format!("process loopback {step}: {e}"))
}

/// Open a capture of one process's audio output, no virtual device needed.
pub fn open_process_loopback(pid: u32) -> Result<Capture> {
    init_com();
    unsafe {
        let ev = CreateEventW(None, true, false, None)?;
        let handler: IActivateAudioInterfaceCompletionHandler = ActivationDone { done: AudioEvent(ev) }.into();

        // Leaked on purpose: the async activation may still be reading this
        // after a timeout below returns, when a stack copy would be dead.
        // One small allocation per process-loopback open.
        let params = Box::leak(Box::new(AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        }));
        // Hand-built VT_BLOB PROPVARIANT carrying the activation params.
        let raw = windows_core::imp::PROPVARIANT {
            Anonymous: windows_core::imp::PROPVARIANT_0 {
                Anonymous: windows_core::imp::PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: windows_core::imp::PROPVARIANT_0_0_0 {
                        blob: windows_core::imp::BLOB {
                            cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                            pBlobData: params as *const AUDIOCLIENT_ACTIVATION_PARAMS as *mut u8,
                        },
                    },
                },
            },
        };
        let pv = windows::core::PROPVARIANT::from_raw(raw);

        let call = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&pv),
            &handler,
        );
        // The blob points at the leaked params above, not task memory, so
        // the PROPVARIANT must never drop (it would free the Rust allocation
        // with CoTaskMemFree). Forget it before the `?` below can return.
        std::mem::forget(pv);
        let op: IActivateAudioInterfaceAsyncOperation = call.map_err(|e| label(e, "activate call"))?;
        if WaitForSingleObject(ev, 5000) != WAIT_OBJECT_0 {
            return Err(Error::from_hresult(HRESULT(0x800705B4u32 as i32)));
        }
        let mut hr = HRESULT(0);
        let mut unk: Option<windows::core::IUnknown> = None;
        op.GetActivateResult(&mut hr, &mut unk)
            .map_err(|e| label(e, "get result"))?;
        hr.ok().map_err(|e| label(e, "activation refused"))?;
        let client: IAudioClient = unk
            .ok_or_else(|| Error::from_hresult(HRESULT(0x80004005u32 as i32)))?
            .cast()
            .map_err(|e| label(e, "cast client"))?;
        // The process-loopback device has no mix format to query; the
        // documented pattern is a caller-supplied float32 stereo format and
        // the loopback flag.
        let fmt = WAVEFORMATEX {
            wFormatTag: 3, // IEEE float
            nChannels: 2,
            nSamplesPerSec: 48000,
            nAvgBytesPerSec: 48000 * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                buf_capture(),
                0,
                &fmt,
                None,
            )
            .map_err(|e| label(e, "init client"))?;
        let cc: IAudioCaptureClient = client
            .GetService()
            .map_err(|e| label(e, "get capture client"))?;
        client.Start().map_err(|e| label(e, "start capture"))?;
        Ok(Capture {
            client,
            cc,
            event: None,
            channels: 2,
            rate: 48000,
            sample: Sample::F32,
        })
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct ActivationDone {
    /// Owns the event, so its handle is closed when the handler is released,
    /// whether the activation finished or timed out.
    done: AudioEvent,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationDone_Impl {
    fn ActivateCompleted(
        &self,
        _op: Option<&IActivateAudioInterfaceAsyncOperation>,
    ) -> Result<()> {
        unsafe {
            let _ = SetEvent(self.done.0);
        }
        Ok(())
    }
}

impl Capture {
    pub(crate) fn event_handle(&self) -> Option<HANDLE> {
        self.event.as_ref().map(|e| e.0)
    }

    /// Pull every available packet into `out` as interleaved f32 samples.
    /// Returns the frame count pulled this pass.
    pub fn drain(&self, out: &mut Vec<f32>) -> Result<usize> {
        unsafe {
            let mut total = 0usize;
            loop {
                let pk = self.cc.GetNextPacketSize()?;
                if pk == 0 {
                    break;
                }
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                self.cc.GetBuffer(&mut ptr, &mut frames, &mut flags, None, None)?;
                let n = (frames as usize) * self.channels as usize;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || ptr.is_null() {
                    out.extend(std::iter::repeat(0.0).take(n));
                } else {
                    // Convert from the layout the stream was opened with;
                    // the count is samples either way, the stride is not f32's
                    // unless the mix format was float.
                    match self.sample {
                        Sample::F32 => {
                            let slice = std::slice::from_raw_parts(ptr as *const f32, n);
                            out.extend(slice.iter().copied());
                        }
                        Sample::I16 => {
                            let slice = std::slice::from_raw_parts(ptr as *const i16, n);
                            out.extend(slice.iter().map(|v| *v as f32 / 32_768.0));
                        }
                        Sample::I32 => {
                            let slice = std::slice::from_raw_parts(ptr as *const i32, n);
                            out.extend(slice.iter().map(|v| *v as f32 / 2_147_483_648.0));
                        }
                    }
                }
                self.cc.ReleaseBuffer(frames)?;
                total += frames as usize;
            }
            Ok(total)
        }
    }

    pub fn stop(&self) -> Result<()> {
        unsafe {
            let _ = self.client.Stop();
            Ok(())
        }
    }
}

/// How samples are laid out in the device's buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    F32,
    /// 24-bit sound in 32-bit slots, or full 32-bit.
    I32,
    I16,
}

impl Sample {
    fn bits(self) -> (u16, u16) {
        match self {
            Sample::F32 => (32, 32),
            Sample::I32 => (32, 24),
            Sample::I16 => (16, 16),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Sample::F32 => "32-bit float",
            Sample::I32 => "24-bit",
            Sample::I16 => "16-bit",
        }
    }

    /// Put sample `i` into a device buffer. Non-finite becomes silence;
    /// integer layouts clamp to full scale, float passes hot samples
    /// through (the device saturates), matching the ASIO writer.
    unsafe fn put(self, buf: *mut u8, i: usize, v: f32) {
        let v = if v.is_finite() { v } else { 0.0 };
        match self {
            Sample::F32 => *(buf as *mut f32).add(i) = v,
            Sample::I32 => *(buf as *mut i32).add(i) = (v.clamp(-1.0, 1.0) as f64 * i32::MAX as f64) as i32,
            Sample::I16 => *(buf as *mut i16).add(i) = (v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16,
        }
    }
}

/// A running render stream on a destination endpoint.
pub struct Render {
    client: IAudioClient,
    rc: IAudioRenderClient,
    pub channels: u16,
    pub rate: u32,
    buf_frames: u32,
    event: Option<AudioEvent>,
    sample: Sample,
    /// True when Etcher holds the device alone.
    pub exclusive: bool,
    /// Why exclusive mode was asked for but not given, when it was refused.
    pub note: Option<String>,
}

pub fn open_render(dev: &IMMDevice) -> Result<Render> {
    init_com();
    let mut note = None;
    if exclusive() {
        match unsafe { open_exclusive(dev) } {
            Ok(r) => return Ok(r),
            Err(why) => {
                let name = unsafe { device_name(dev) }.unwrap_or_else(|_| "This device".into());
                crate::applog::warn("routing", format!("{name} refused exclusive mode: {why}"));
                refused(&name, &why);
                note = Some(format!("{name} refused exclusive mode: {why}. Playing shared instead."));
            }
        }
    }
    unsafe {
        let (client, wf) = init_with_buffer(dev, 0, buf_render())?;
        // Write at the layout the mix format really carries, not float
        // assumed: writing f32 into a PCM16 buffer overruns it.
        let sample = match sample_of(wf) {
            Ok(s) => s,
            Err(m) => {
                CoTaskMemFree(Some(wf.cast()));
                return Err(Error::new(HRESULT(0x80004005u32 as i32), m));
            }
        };
        let rc: IAudioRenderClient = client.GetService()?;
        client.Start()?;
        let (channels, rate) = fmt_of(wf);
        let buf_frames = client.GetBufferSize()?;
        CoTaskMemFree(Some(wf.cast()));
        Ok(Render {
            client,
            rc,
            channels,
            rate,
            buf_frames,
            event: None,
            sample,
            exclusive: false,
            note,
        })
    }
}

/// The usual speaker layout for a channel count.
fn channel_mask(ch: u16) -> u32 {
    match ch {
        1 => 0x4,
        2 => 0x3,
        4 => 0x33,
        6 => 0x3F,
        8 => 0x63F,
        _ => 0,
    }
}

fn ext_format(sample: Sample, ch: u16, rate: u32, mask: u32) -> WAVEFORMATEXTENSIBLE {
    let (bits, valid) = sample.bits();
    let align = ch * bits / 8;
    let sub = if sample == Sample::F32 { 0x00000003_0000_0010_8000_00aa00389b71u128 } else { 0x00000001_0000_0010_8000_00aa00389b71u128 };
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: 0xFFFE,
            nChannels: ch,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * align as u32,
            nBlockAlign: align,
            wBitsPerSample: bits,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: valid },
        dwChannelMask: mask,
        SubFormat: windows::core::GUID::from_u128(sub),
    }
}

/// A plain-English reason for an exclusive-mode refusal.
fn refusal(e: &Error) -> String {
    match e.code() {
        c if c == AUDCLNT_E_DEVICE_IN_USE => "another app already holds it in exclusive mode".into(),
        c if c == AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED => {
            "Windows is set not to let apps take it over (Sound settings, the device's Properties, Advanced: \"Allow applications to take exclusive control of this device\")".into()
        }
        c => format!("{} ({:#010x})", e.message().trim(), c.0 as u32),
    }
}

/// Open a real playing device for Etcher alone. Tries 32-bit float, then
/// 24-bit, then 16-bit, at the device's own rate and channel count.
unsafe fn open_exclusive(dev: &IMMDevice) -> std::result::Result<Render, String> {
    let probe = activate_client(dev).map_err(|e| refusal(&e))?;
    let mix = probe.GetMixFormat().map_err(|e| refusal(&e))?;
    let (ch, rate) = fmt_of(mix);
    let mask = if (*mix).wFormatTag == 0xFFFE && (*mix).cbSize >= 22 {
        let m = (*(mix as *const WAVEFORMATEXTENSIBLE)).dwChannelMask;
        if m == 0 { channel_mask(ch) } else { m }
    } else {
        channel_mask(ch)
    };
    CoTaskMemFree(Some(mix.cast()));
    let mut period = 0i64;
    probe.GetDevicePeriod(Some(&mut period), None).map_err(|e| refusal(&e))?;
    let buf = buf_render().max(period * 3);
    for sample in [Sample::F32, Sample::I32, Sample::I16] {
        let wf = ext_format(sample, ch, rate, mask);
        let fp = &wf as *const WAVEFORMATEXTENSIBLE as *const WAVEFORMATEX;
        let hr = probe.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, fp, None);
        if hr == AUDCLNT_E_DEVICE_IN_USE || hr == AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED {
            return Err(refusal(&Error::from(hr)));
        }
        if hr.is_err() {
            continue;
        }
        let client = init_exclusive(dev, fp, buf, rate).map_err(|e| refusal(&e))?;
        let rc: IAudioRenderClient = client.GetService().map_err(|e| refusal(&e))?;
        let buf_frames = client.GetBufferSize().map_err(|e| refusal(&e))?;
        // Exclusive streams start from a full buffer of silence.
        if let Ok(p) = rc.GetBuffer(buf_frames) {
            std::ptr::write_bytes(p, 0, buf_frames as usize * (ch as usize) * (sample.bits().0 as usize / 8));
            let _ = rc.ReleaseBuffer(buf_frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32);
        }
        client.Start().map_err(|e| refusal(&e))?;
        crate::applog::info("routing", format!("exclusive mode: {} Hz, {ch} ch, {}", rate, sample.label()));
        return Ok(Render { client, rc, channels: ch, rate, buf_frames, event: None, sample, exclusive: true, note: None });
    }
    Err(format!("it takes none of 32-bit float, 24-bit or 16-bit at {} Hz with {ch} channels", rate))
}

/// Initialize for exclusive use, fixing the buffer length once if the driver
/// wants it lined up with its own block size.
unsafe fn init_exclusive(dev: &IMMDevice, fp: *const WAVEFORMATEX, buf: i64, rate: u32) -> Result<IAudioClient> {
    let client = activate_client(dev)?;
    match client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, 0, buf, 0, fp, None) {
        Ok(()) => Ok(client),
        Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
            let frames = client.GetBufferSize()?;
            let aligned = aligned_buffer_100ns(frames, rate);
            let client = activate_client(dev)?;
            client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, 0, aligned, 0, fp, None)?;
            Ok(client)
        }
        Err(e) => Err(e),
    }
}

pub fn open_etcher_feed(dev: &IMMDevice) -> Result<Render> {
    unsafe {
        let (client, event) = event_client(dev, 0)?;
        let rc: IAudioRenderClient = client.GetService()?;
        let buf_frames = client.GetBufferSize()?;
        rc.GetBuffer(buf_frames)?;
        rc.ReleaseBuffer(buf_frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
        client.Start()?;
        Ok(Render { client, rc, channels: 2, rate: 48_000, buf_frames, event: Some(event), sample: Sample::F32, exclusive: false, note: None })
    }
}

impl Render {
    pub fn event_driven(&self) -> bool {
        self.event.is_some()
    }

    pub(crate) fn event_handle(&self) -> Option<HANDLE> {
        self.event.as_ref().map(|e| e.0)
    }

    pub fn capacity(&self) -> usize {
        self.buf_frames as usize
    }

    /// Fill everything the device will take from the queue, gain applied.
    /// A starved queue renders silence.
    pub fn fill(&self, src: &mut VecDeque<f32>, gain: f32) -> Result<usize> {
        unsafe {
            let pad = self.client.GetCurrentPadding()?;
            let avail = self.buf_frames.saturating_sub(pad);
            if avail == 0 {
                return Ok(0);
            }
            let buf = self.rc.GetBuffer(avail)?;
            let need = (avail as usize) * self.channels as usize;
            for i in 0..need {
                let s = src.pop_front().unwrap_or(0.0);
                self.sample.put(buf, i, s * gain);
            }
            self.rc.ReleaseBuffer(avail, 0)?;
            Ok(avail as usize)
        }
    }

    /// Frames the device can take right now.
    pub fn space(&self) -> Result<u32> {
        unsafe { Ok(self.buf_frames.saturating_sub(self.client.GetCurrentPadding()?)) }
    }

    /// Frames already queued in the device, waiting to play.
    pub fn queued(&self) -> Result<u32> {
        unsafe { self.client.GetCurrentPadding() }
    }

    /// Write interleaved samples, at most what fits. Returns frames written.
    pub fn write(&self, data: &[f32]) -> Result<usize> {
        let ch = self.channels as usize;
        let want = (data.len() / ch) as u32;
        let n = want.min(self.space()?);
        if n == 0 {
            return Ok(0);
        }
        unsafe {
            let buf = self.rc.GetBuffer(n)?;
            for i in 0..(n as usize * ch) {
                // Sample::put owns the policy (finite guard, integer clamp);
                // pre-clamping here would hard-clip float devices at 0 dBFS.
                self.sample.put(buf, i, data[i]);
            }
            self.rc.ReleaseBuffer(n, 0)?;
        }
        Ok(n as usize)
    }

    pub fn stop(&self) -> Result<()> {
        unsafe {
            let _ = self.client.Stop();
            Ok(())
        }
    }
}

/// Adapt a chunk between channel counts: mono to stereo duplicates, stereo to
/// mono averages, equal passes through, other shapes error out.
pub fn adapt(chunk: &[f32], from: u16, to: u16) -> Result<Vec<f32>> {
    match (from, to) {
        (a, b) if a == b => Ok(chunk.to_vec()),
        (1, 2) => Ok(chunk.iter().flat_map(|s| [*s, *s]).collect()),
        (2, 1) => Ok(chunk
            .chunks_exact(2)
            .map(|p| (p[0] + p[1]) * 0.5)
            .collect()),
        (a, b) => Err(Error::new(
            HRESULT(0x80004005u32 as i32),
            format!("cannot adapt {a}ch to {b}ch"),
        )),
    }
}

/// What came back from a pair test.
pub struct PairResult {
    pub play: String,
    pub heard: String,
    pub frames: usize,
    pub rms_db: f32,
    pub freq_hz: f32,
}

/// Play a quiet 1 kHz tone into `play` and listen on `record` (a recording
/// endpoint), or on `play`'s own loopback when `record` is empty. Proves a
/// virtual cable carries sound end to end. The first half second is skipped.
pub fn pair_test(play: &str, record: &str, seconds: u64) -> std::result::Result<PairResult, String> {
    init_com();
    let (pep, pdev) = find_device(play, Flow::Render).map_err(|e| format!("{play}: {e}"))?;
    let render = open_render(&pdev).map_err(|e| format!("{play}: {e}"))?;
    let (heard, cap) = if record.is_empty() {
        (format!("{} (loopback)", pep.name), open_device_loopback(&pdev).map_err(|e| e.to_string())?)
    } else {
        let (rep, rdev) = find_device(record, Flow::Capture).map_err(|e| format!("{record}: {e}"))?;
        (rep.name, open_capture(&rdev).map_err(|e| format!("{record}: {e}"))?)
    };
    let (pch, prate) = (render.channels as usize, render.rate as f64);
    let start = Instant::now();
    let deadline = start + Duration::from_secs(seconds.max(1));
    let mut pos = 0u64;
    let mut got: Vec<f32> = Vec::new();
    let mut tmp: Vec<f32> = Vec::new();
    while Instant::now() < deadline {
        let space = render.space().map_err(|e| e.to_string())? as usize;
        if space > 0 {
            let mut buf = Vec::with_capacity(space * pch);
            for f in 0..space as u64 {
                let v = 0.25 * (2.0 * std::f64::consts::PI * 1000.0 * (pos + f) as f64 / prate).sin() as f32;
                buf.extend(std::iter::repeat(v).take(pch));
            }
            pos += render.write(&buf).map_err(|e| e.to_string())? as u64;
        }
        tmp.clear();
        let _ = cap.drain(&mut tmp);
        if start.elapsed() > Duration::from_millis(500) {
            got.extend(tmp.chunks_exact(cap.channels as usize).map(|c| c[0]));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = cap.stop();
    let _ = render.stop();
    let rms = if got.is_empty() { 0.0 } else { (got.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / got.len() as f64).sqrt() };
    let crossings = got.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
    let secs = got.len() as f64 / cap.rate as f64;
    Ok(PairResult {
        play: format!("{} ({} ch, {} Hz)", pep.name, render.channels, render.rate),
        heard,
        frames: got.len(),
        rms_db: (20.0 * rms.max(1e-10).log10()) as f32,
        freq_hz: if secs > 0.0 { (crossings as f64 / secs) as f32 } else { 0.0 },
    })
}

/// Silent end-to-end proof: render zeros to a device while capturing this
/// process's own audio through the per-process loopback. Nothing is audible.
/// Returns the device summary and captured frames, proving both paths ran.
pub fn self_test(seconds: u64, device: &str) -> std::result::Result<(String, usize), String> {
    init_com();
    let (ep, dev) = if device.is_empty() {
        default_device(Flow::Render).map_err(|e| e.to_string())?
    } else {
        find_device(device, Flow::Render).map_err(|e| e.to_string())?
    };
    let render = open_render(&dev).map_err(|e| e.to_string())?;
    let cap = open_process_loopback(std::process::id()).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(seconds.max(1));
    let mut q: VecDeque<f32> = VecDeque::new();
    let mut tmp: Vec<f32> = Vec::new();
    let mut frames = 0usize;
    while Instant::now() < deadline {
        if let Ok(n) = cap.drain(&mut tmp) {
            frames += n / cap.channels as usize;
            tmp.clear();
        }
        let _ = render.fill(&mut q, 0.0);
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = cap.stop();
    let _ = render.stop();
    Ok((
        format!("{} ({} ch, {} Hz)", ep.name, render.channels, render.rate),
        frames,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn found(p: &Pick) -> Option<usize> {
        match p {
            Pick::Found(i) => Some(*i),
            _ => None,
        }
    }

    #[test]
    fn exact_name_beats_earlier_substring() {
        let ns = names(&["Speakers (USB)", "Speakers"]);
        assert_eq!(found(&pick_endpoint(&ns, "speakers")), Some(1));
        assert_eq!(found(&pick_endpoint(&ns, "  Speakers  ")), Some(1));
    }

    #[test]
    fn one_substring_hit_is_found() {
        let ns = names(&["Speakers", "USB Interface"]);
        assert_eq!(found(&pick_endpoint(&ns, "usb")), Some(1));
    }

    #[test]
    fn duplicate_names_are_ambiguous_not_first() {
        let ns = names(&["Speakers", "Speakers", "Other"]);
        match pick_endpoint(&ns, "Speakers") {
            Pick::Ambiguous(c) => assert_eq!(c, vec!["Speakers".to_string(), "Speakers".to_string()]),
            _ => panic!("expected ambiguous"),
        }
    }

    #[test]
    fn many_substring_hits_are_ambiguous_listing_candidates() {
        let ns = names(&["USB Mic", "USB Speakers"]);
        match pick_endpoint(&ns, "USB") {
            Pick::Ambiguous(c) => assert_eq!(c.len(), 2),
            _ => panic!("expected ambiguous"),
        }
    }

    #[test]
    fn no_hit_and_empty_query() {
        let ns = names(&["Speakers"]);
        assert!(matches!(pick_endpoint(&ns, "nope"), Pick::NotFound));
        assert!(matches!(pick_endpoint(&ns, ""), Pick::NotFound));
        assert!(matches!(pick_endpoint(&ns, "  "), Pick::NotFound));
    }

    fn plain(tag: u16, bits: u16) -> WAVEFORMATEX {
        WAVEFORMATEX {
            wFormatTag: tag,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 48_000 * (bits / 8) as u32 * 2,
            nBlockAlign: 2 * bits / 8,
            wBitsPerSample: bits,
            cbSize: 0,
        }
    }

    #[test]
    fn mix_formats_derive_their_sample_layout() {
        unsafe {
            let f32wf = plain(3, 32);
            assert_eq!(sample_of(&f32wf).unwrap(), Sample::F32);
            let pcm16 = plain(1, 16);
            assert_eq!(sample_of(&pcm16).unwrap(), Sample::I16);
            let pcm32 = plain(1, 32);
            assert_eq!(sample_of(&pcm32).unwrap(), Sample::I32);
            // Packed 24-bit and 64-bit float have no layout we write safely.
            let pcm24 = plain(1, 24);
            assert!(sample_of(&pcm24).is_err());
            let f64wf = plain(3, 64);
            assert!(sample_of(&f64wf).is_err());
            let alaw = plain(6, 8);
            assert!(sample_of(&alaw).is_err());
            // Extensible shapes built the way exclusive mode builds them.
            let ext24 = ext_format(Sample::I32, 2, 48_000, 0x3);
            assert_eq!(sample_of(&ext24.Format).unwrap(), Sample::I32);
            let extf = ext_format(Sample::F32, 2, 48_000, 0x3);
            assert_eq!(sample_of(&extf.Format).unwrap(), Sample::F32);
        }
    }

    #[test]
    fn sample_put_guards_and_clamps_by_kind() {
        unsafe {
            let mut buf = [0u8; 32];
            Sample::F32.put(buf.as_mut_ptr(), 0, 4.0);
            assert_eq!(*(buf.as_ptr() as *const f32), 4.0);
            Sample::F32.put(buf.as_mut_ptr(), 1, f32::NAN);
            assert_eq!(*(buf.as_ptr() as *const f32).add(1), 0.0);
            Sample::I16.put(buf.as_mut_ptr(), 2, 4.0);
            assert_eq!(*(buf.as_ptr() as *const i16).add(2), i16::MAX);
            Sample::I16.put(buf.as_mut_ptr(), 3, f32::INFINITY);
            assert_eq!(*(buf.as_ptr() as *const i16).add(3), 0);
        }
    }

    #[test]
    fn aligned_buffer_rounds_frames_to_100ns() {
        assert_eq!(aligned_buffer_100ns(480, 48_000), 100_000);
        assert_eq!(aligned_buffer_100ns(512, 44_100), 116_100);
        assert_eq!(aligned_buffer_100ns(0, 48_000), 0);
        assert_eq!(aligned_buffer_100ns(480, 0), 0);
    }
}
