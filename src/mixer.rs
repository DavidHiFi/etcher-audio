//! The volume mixer: every app playing on every device, with its level,
//! volume and mute, plus each device's own volume. Reads Windows' own audio
//! sessions, so changes here are the same ones the Windows mixer makes.

use crate::procs;
use crate::wasapi::{self, Flow};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{Interface, GUID};
use windows::Win32::Foundation::BOOL;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl, IAudioSessionControl2,
    IAudioSessionManager2, IMMDevice, ISimpleAudioVolume,
};
use windows::Win32::System::Com::{CoTaskMemFree, CLSCTX_ALL};

#[derive(Serialize, Clone)]
pub struct App {
    /// exe name in lower case: the key for changes.
    pub key: String,
    pub name: String,
    pub volume: f32,
    pub muted: bool,
    pub peak: f32,
    pub playing: bool,
}

#[derive(Serialize, Clone)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub flow: &'static str,
    pub default: bool,
    pub volume: f32,
    pub muted: bool,
    pub peak: f32,
    pub apps: Vec<App>,
}

#[derive(Serialize, Clone, Default)]
pub struct Snapshot {
    pub devices: Vec<Device>,
}

static CACHE: Mutex<Option<(Instant, Snapshot)>> = Mutex::new(None);

/// A fresh read, at most ~10 times a second however many pages ask.
pub fn snapshot() -> Result<Snapshot, String> {
    let mut g = CACHE.lock().map_err(|_| "mixer busy")?;
    if let Some((t, s)) = g.as_ref() {
        if t.elapsed() < Duration::from_millis(90) {
            return Ok(s.clone());
        }
    }
    let s = read().map_err(|e| e.to_string())?;
    *g = Some((Instant::now(), s.clone()));
    Ok(s)
}

fn invalidate() {
    if let Ok(mut g) = CACHE.lock() {
        *g = None;
    }
}

fn read() -> windows::core::Result<Snapshot> {
    wasapi::init_com();
    let names: HashMap<u32, String> = procs::list().into_iter().map(|p| (p.pid, p.exe)).collect();
    let mut out = Snapshot::default();
    for (ep, dev) in wasapi::devices()? {
        unsafe {
            let (volume, muted) = endpoint_volume(&dev).unwrap_or((1.0, false));
            let peak = dev
                .Activate::<IAudioMeterInformation>(CLSCTX_ALL, None)
                .and_then(|m| m.GetPeakValue())
                .unwrap_or(0.0);
            let apps = if ep.flow == Flow::Render { sessions(&dev, &names).unwrap_or_default() } else { Vec::new() };
            out.devices.push(Device {
                id: ep.id,
                name: ep.name,
                flow: if ep.flow == Flow::Render { "render" } else { "capture" },
                default: ep.is_default,
                volume,
                muted,
                peak,
                apps,
            });
        }
    }
    Ok(out)
}

unsafe fn endpoint_volume(dev: &IMMDevice) -> windows::core::Result<(f32, bool)> {
    let v: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None)?;
    Ok((v.GetMasterVolumeLevelScalar()?, v.GetMute()?.as_bool()))
}

struct Sess {
    ctl: IAudioSessionControl,
    key: String,
    pid: u32,
}

unsafe fn each_session(dev: &IMMDevice, names: &HashMap<u32, String>) -> windows::core::Result<Vec<Sess>> {
    let mgr: IAudioSessionManager2 = dev.Activate(CLSCTX_ALL, None)?;
    let en = mgr.GetSessionEnumerator()?;
    let mut out = Vec::new();
    for i in 0..en.GetCount()? {
        let ctl = en.GetSession(i)?;
        if ctl.GetState()? == AudioSessionStateExpired {
            continue;
        }
        let c2: IAudioSessionControl2 = ctl.cast()?;
        let pid = c2.GetProcessId().unwrap_or(0);
        let key = if c2.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK {
            "#system".to_string()
        } else {
            match names.get(&pid) {
                Some(exe) => exe.to_lowercase(),
                None => continue,
            }
        };
        out.push(Sess { ctl, key, pid });
    }
    Ok(out)
}

unsafe fn sessions(dev: &IMMDevice, names: &HashMap<u32, String>) -> windows::core::Result<Vec<App>> {
    let mut apps: Vec<App> = Vec::new();
    for s in each_session(dev, names)? {
        let vol: ISimpleAudioVolume = s.ctl.cast()?;
        let peak = s
            .ctl
            .cast::<IAudioMeterInformation>()
            .and_then(|m| m.GetPeakValue())
            .unwrap_or(0.0);
        let playing = s.ctl.GetState().map(|st| st == AudioSessionStateActive).unwrap_or(false);
        let volume = vol.GetMasterVolume().unwrap_or(1.0);
        let muted = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
        if let Some(a) = apps.iter_mut().find(|a| a.key == s.key) {
            a.peak = a.peak.max(peak);
            a.playing |= playing;
            continue;
        }
        let name = if s.key == "#system" {
            "System sounds".to_string()
        } else {
            let shown = display_name(&s.ctl);
            shown.unwrap_or_else(|| procs::friendly_for(s.pid, names.get(&s.pid).map(String::as_str).unwrap_or(&s.key)))
        };
        apps.push(App {
            key: s.key,
            name,
            volume,
            muted,
            peak,
            playing,
        });
    }
    apps.sort_by(|a, b| (a.key == "#system").cmp(&(b.key == "#system")).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(apps)
}

unsafe fn display_name(ctl: &IAudioSessionControl) -> Option<String> {
    let p = ctl.GetDisplayName().ok()?;
    if p.is_null() {
        return None;
    }
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    let s = s.trim().to_string();
    (!s.is_empty() && !s.starts_with('@')).then_some(s)
}

/// Set one app's volume and/or mute on one device (every session it owns).
pub fn set_app(device: &str, key: &str, volume: Option<f32>, muted: Option<bool>) -> Result<(), String> {
    wasapi::init_com();
    let names: HashMap<u32, String> = procs::list().into_iter().map(|p| (p.pid, p.exe)).collect();
    let dev = wasapi::device_by_id(device).map_err(|e| format!("device gone: {e}"))?;
    let mut hit = false;
    unsafe {
        for s in each_session(&dev, &names).map_err(|e| e.to_string())? {
            if s.key != key {
                continue;
            }
            let vol: ISimpleAudioVolume = s.ctl.cast().map_err(|e| e.to_string())?;
            if let Some(v) = volume {
                vol.SetMasterVolume(v.clamp(0.0, 1.0), &GUID::zeroed()).map_err(|e| e.to_string())?;
            }
            if let Some(m) = muted {
                vol.SetMute(BOOL::from(m), &GUID::zeroed()).map_err(|e| e.to_string())?;
            }
            hit = true;
        }
    }
    invalidate();
    if hit {
        Ok(())
    } else {
        Err("that app isn't playing on this device any more".into())
    }
}

/// Set a device's own volume and/or mute.
pub fn set_device(device: &str, volume: Option<f32>, muted: Option<bool>) -> Result<(), String> {
    wasapi::init_com();
    let dev = wasapi::device_by_id(device).map_err(|e| format!("device gone: {e}"))?;
    unsafe {
        let v: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None).map_err(|e| e.to_string())?;
        if let Some(x) = volume {
            v.SetMasterVolumeLevelScalar(x.clamp(0.0, 1.0), &GUID::zeroed()).map_err(|e| e.to_string())?;
        }
        if let Some(m) = muted {
            v.SetMute(BOOL::from(m), &GUID::zeroed()).map_err(|e| e.to_string())?;
        }
    }
    invalidate();
    Ok(())
}

/// The default microphone's mute, for the tray.
pub fn mic_muted() -> Option<bool> {
    wasapi::init_com();
    let (_, dev) = wasapi::default_device(Flow::Capture).ok()?;
    unsafe { endpoint_volume(&dev).ok().map(|(_, m)| m) }
}

pub fn set_mic_muted(m: bool) -> Result<(), String> {
    wasapi::init_com();
    let (ep, _) = wasapi::default_device(Flow::Capture).map_err(|e| e.to_string())?;
    set_device(&ep.id, None, Some(m))
}
