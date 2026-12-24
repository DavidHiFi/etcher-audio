//! Programs that use sound, and which device each one plays to or records from.

// Windows' own names
#![allow(non_snake_case)]

use crate::endpoints::{endpoint_id, enumerator, flow};
use crate::win::{self, text, wide};
use base64::Engine;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::Mutex;
use windows::core::{interface, IInspectable, IUnknown, IUnknown_Vtbl, Interface, Result, GUID, HRESULT, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, S_OK};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::Media::Audio::{
    eAll, eCapture, eRender, AudioSessionStateExpired, EDataFlow, IAudioSessionControl2, IAudioSessionManager2, DEVICE_STATE_ACTIVE,
};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows::Win32::UI::Shell::SHDefExtractIconW;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

#[derive(Clone, Debug, Serialize)]
pub struct Program {
    pub pid: u32,
    pub exe: String,
    pub name: String,
    pub icon_png_base64: String,
    /// The Etcher device's id if it is one of ours, otherwise Windows' id. Null means Windows' default.
    pub output_device: Option<String>,
    pub input_device: Option<String>,
}

/// What Windows' volume mixer page uses to give a program its own device. The unused slots keep the table in
/// order; the layout is the same in both versions, only the id changed with Windows build 21390.
#[interface("ab3d4648-e242-459f-b02f-541c70306324")]
unsafe trait IAudioPolicyConfig: IUnknown {
    unsafe fn GetIids(&self, count: *mut u32, ids: *mut *mut GUID) -> HRESULT;
    unsafe fn GetRuntimeClassName(&self, name: *mut *mut c_void) -> HRESULT;
    unsafe fn GetTrustLevel(&self, level: *mut i32) -> HRESULT;
    unsafe fn unused_06(&self) -> HRESULT;
    unsafe fn unused_07(&self) -> HRESULT;
    unsafe fn unused_08(&self) -> HRESULT;
    unsafe fn unused_09(&self) -> HRESULT;
    unsafe fn unused_10(&self) -> HRESULT;
    unsafe fn unused_11(&self) -> HRESULT;
    unsafe fn unused_12(&self) -> HRESULT;
    unsafe fn unused_13(&self) -> HRESULT;
    unsafe fn unused_14(&self) -> HRESULT;
    unsafe fn unused_15(&self) -> HRESULT;
    unsafe fn unused_16(&self) -> HRESULT;
    unsafe fn unused_17(&self) -> HRESULT;
    unsafe fn unused_18(&self) -> HRESULT;
    unsafe fn unused_19(&self) -> HRESULT;
    unsafe fn unused_20(&self) -> HRESULT;
    unsafe fn unused_21(&self) -> HRESULT;
    unsafe fn unused_22(&self) -> HRESULT;
    unsafe fn unused_23(&self) -> HRESULT;
    unsafe fn unused_24(&self) -> HRESULT;
    unsafe fn SetPersistedDefaultAudioEndpoint(&self, pid: u32, flow: i32, role: i32, device: *mut c_void) -> HRESULT;
    unsafe fn GetPersistedDefaultAudioEndpoint(&self, pid: u32, flow: i32, role: i32, device: *mut *mut c_void) -> HRESULT;
}

const BEFORE_21390: GUID = GUID::from_u128(0x2a59116d_6c4f_45e0_a74f_707e3fef9258);
const PLAYBACK_INTERFACE: &str = "#{e6327cad-dcec-4949-ae8a-991e976a79d2}";
const RECORDING_INTERFACE: &str = "#{2eef81be-33fa-4800-9670-1cd474972c3f}";
const PREFIX: &str = "\\\\?\\SWD#MMDEVAPI#";
/// Console, multimedia and communications.
const ROLES: [i32; 3] = [0, 1, 2];

fn policy() -> Result<IAudioPolicyConfig> {
    win::init_com();
    unsafe {
        let factory: IInspectable = RoGetActivationFactory(&HSTRING::from("Windows.Media.Internal.AudioPolicyConfig"))?;
        factory.cast().or_else(|error| {
            let mut old = std::ptr::null_mut();
            if factory.query(&BEFORE_21390, &mut old).is_ok() { Ok(IAudioPolicyConfig::from_raw(old)) } else { Err(error) }
        })
    }
}

fn wrap(endpoint: &str, flow: EDataFlow) -> String {
    format!("{PREFIX}{endpoint}{}", if flow == eRender { PLAYBACK_INTERFACE } else { RECORDING_INTERFACE })
}

fn unwrap(device: &str) -> Option<String> {
    let id = device.get(PREFIX.len()..).filter(|_| device[..PREFIX.len()].eq_ignore_ascii_case(PREFIX))?;
    Some(id.rsplit_once('#')?.0.to_owned())
}

fn chosen(policy: &IAudioPolicyConfig, pid: u32, flow: EDataFlow) -> Option<String> {
    let mut raw = std::ptr::null_mut();
    unsafe {
        policy.GetPersistedDefaultAudioEndpoint(pid, flow.0, 1, &mut raw).ok().ok()?;
        // an HSTRING is a single pointer, null when empty, and ours to free
        let device: HSTRING = std::mem::transmute(raw);
        unwrap(&device.to_string_lossy())
    }
}

/// Every program with sound open. `etcher_id` turns Windows' id for one of our devices into the Etcher id.
pub fn list(etcher_id: impl Fn(&str) -> Option<String>) -> Result<Vec<Program>> {
    let running = processes();
    let mut pids: BTreeMap<String, u32> = BTreeMap::new();
    for (pid, _) in sessions()? {
        let Some(exe) = running.get(&pid) else { continue };
        pids.entry(exe.to_lowercase()).or_insert(pid);
    }
    let policy = policy().inspect_err(|e| crate::log!("programs' devices cannot be read: {e}")).ok();
    let device = |pid, flow| {
        let id = chosen(policy.as_ref()?, pid, flow)?;
        Some(etcher_id(&id).unwrap_or(id))
    };
    let mut programs: Vec<Program> = pids
        .into_values()
        .map(|pid| {
            let exe = running[&pid].clone();
            let (name, icon_png_base64) = looks(pid, &exe);
            Program { pid, exe, name, icon_png_base64, output_device: device(pid, eRender), input_device: device(pid, eCapture) }
        })
        .collect();
    programs.sort_by_cached_key(|p| p.name.to_lowercase());
    Ok(programs)
}

/// Gives a program its own device, or with `None` puts it back on Windows' default. Windows remembers it.
pub fn choose(exe: &str, playback: bool, endpoint: Option<&str>, allow_live: bool) -> std::result::Result<(), String> {
    win::may_change_windows(allow_live)?;
    let fail = |e: windows::core::Error| format!("Windows did not take it: {}", e.message());
    let flow = if playback { eRender } else { eCapture };
    let running = processes();
    let is_it = |pid: &u32| running.get(pid).is_some_and(|name| name.eq_ignore_ascii_case(exe));
    let mut pids: Vec<u32> = sessions().map_err(fail)?.into_iter().map(|(pid, _)| pid).filter(is_it).collect();
    if pids.is_empty() {
        pids = running.keys().copied().filter(is_it).collect();
    }
    if pids.is_empty() {
        return Err("That program has closed".into());
    }
    let policy = policy().map_err(fail)?;
    let device = endpoint.map(|id| HSTRING::from(wrap(id, flow))).unwrap_or_default();
    let mut result = Err("That program has closed".into());
    for pid in pids {
        let set = |role| unsafe {
            policy.SetPersistedDefaultAudioEndpoint(pid, flow.0, role, std::mem::transmute_copy(&device)).ok()
        };
        // the first two roles are what counts; Windows can refuse the communications one
        let done = set(ROLES[0]).and(set(ROLES[1]));
        let _ = set(ROLES[2]);
        match done {
            Ok(()) => result = Ok(()),
            Err(e) if result.is_err() => result = Err(fail(e)),
            Err(_) => {}
        }
    }
    result
}

/// The process and direction of every sound session, on every device in use.
fn sessions() -> Result<Vec<(u32, EDataFlow)>> {
    let mut found = vec![];
    unsafe {
        let all = enumerator()?.EnumAudioEndpoints(eAll, DEVICE_STATE_ACTIVE)?;
        for n in 0..all.GetCount()? {
            let Ok(device) = all.Item(n) else { continue };
            // a device can vanish at any moment: the others still count
            let _ = (|| -> Result<()> {
                let flow = flow(&device)?;
                let sessions = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
                for n in 0..sessions.GetCount()? {
                    let session: IAudioSessionControl2 = sessions.GetSession(n)?.cast()?;
                    let pid = session.GetProcessId().unwrap_or(0);
                    if pid != 0 && session.GetState()? != AudioSessionStateExpired && session.IsSystemSoundsSession() != S_OK {
                        found.push((pid, flow));
                    }
                }
                Ok(())
            })()
            .inspect_err(|e| crate::log!("{}: {e}", endpoint_id(&device).unwrap_or_default()));
        }
    }
    Ok(found)
}

fn processes() -> HashMap<u32, String> {
    let mut found = HashMap::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return found };
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more.is_ok() {
            found.insert(entry.th32ProcessID, text(&entry.szExeFile));
            more = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

/// A program's own name and its icon, read once per file.
fn looks(pid: u32, exe: &str) -> (String, String) {
    static KNOWN: Mutex<BTreeMap<String, (String, String)>> = Mutex::new(BTreeMap::new());
    let Some(path) = exe_path(pid) else { return (file_stem(exe), String::new()) };
    if let Some(known) = KNOWN.lock().unwrap().get(&path) {
        return known.clone();
    }
    let looks = (
        description(&path).unwrap_or_else(|| file_stem(exe)),
        icon_png(&path).map(|png| base64::engine::general_purpose::STANDARD.encode(png)).unwrap_or_default(),
    );
    KNOWN.lock().unwrap().insert(path, looks.clone());
    looks
}

fn file_stem(exe: &str) -> String {
    let lower = exe.to_ascii_lowercase();
    exe[..lower.strip_suffix(".exe").unwrap_or(&lower).len()].to_owned()
}

fn exe_path(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0; 1024];
        let mut length = buffer.len() as u32;
        let read = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length);
        let _ = CloseHandle(process);
        read.ok()?;
        Some(String::from_utf16_lossy(&buffer[..length as usize]))
    }
}

/// The file description from a program's version details, in its own language if it says which.
fn description(path: &str) -> Option<String> {
    let path = wide(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(path.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut block = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(path.as_ptr()), 0, size, block.as_mut_ptr().cast()).ok()?;
        let query = |what: &str| {
            let (what, mut at, mut length) = (wide(what), std::ptr::null_mut(), 0);
            let found = VerQueryValueW(block.as_ptr().cast(), PCWSTR(what.as_ptr()), &mut at, &mut length).as_bool();
            (found && !at.is_null() && length > 0).then_some((at as *const u16, length as usize))
        };
        let own = query("\\VarFileInfo\\Translation")
            .filter(|(_, bytes)| *bytes >= 4)
            .map(|(at, _)| format!("{:04x}{:04x}", at.read_unaligned(), at.add(1).read_unaligned()));
        own.into_iter().chain(["040904b0".into(), "040904e4".into()]).find_map(|language| {
            let (at, length) = query(&format!("\\StringFileInfo\\{language}\\FileDescription"))?;
            let found = text(std::slice::from_raw_parts(at, length)).trim().to_owned();
            (!found.is_empty()).then_some(found)
        })
    }
}

fn icon_png(path: &str) -> Option<Vec<u8>> {
    let path = wide(path);
    unsafe {
        let mut icon = HICON::default();
        if SHDefExtractIconW(PCWSTR(path.as_ptr()), 0, 0, Some(&mut icon), None, 48) != S_OK || icon.is_invalid() {
            return None;
        }
        let mut info = ICONINFO::default();
        let read = GetIconInfo(icon, &mut info);
        let _ = DestroyIcon(icon);
        read.ok()?;
        let picture = pixels(info.hbmColor).map(|(width, height, mut colour)| {
            if colour.chunks(4).all(|p| p[3] == 0) {
                // an old icon without transparency of its own: its mask says what shows
                let mask = pixels(info.hbmMask).map(|(_, _, mask)| mask).unwrap_or_default();
                for (n, p) in colour.chunks_mut(4).enumerate() {
                    p[3] = if mask.get(n * 4).is_some_and(|&m| m != 0) { 0 } else { 255 };
                }
            }
            colour.chunks_mut(4).for_each(|p| p.swap(0, 2));
            (width, height, colour)
        });
        for bitmap in [info.hbmColor, info.hbmMask] {
            let _ = DeleteObject(bitmap);
        }
        let (width, height, rgba) = picture?;
        let mut png = vec![];
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().ok()?.write_image_data(&rgba).ok()?;
        Some(png)
    }
}

/// A bitmap as rows of BGRA from the top.
unsafe fn pixels(bitmap: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    let mut size = BITMAP::default();
    if GetObjectW(bitmap, std::mem::size_of::<BITMAP>() as i32, Some((&raw mut size).cast())) == 0 {
        return None;
    }
    let (width, height) = (size.bmWidth, size.bmHeight);
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut data = vec![0; (width * height * 4) as usize];
    let screen = GetDC(None);
    let rows = GetDIBits(screen, bitmap, 0, height as u32, Some(data.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
    ReleaseDC(None, screen);
    (rows == height).then_some((width as u32, height as u32, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_kinds_are_the_ones_windows_uses() {
        use windows::Win32::Media::Audio::{DEVINTERFACE_AUDIO_CAPTURE, DEVINTERFACE_AUDIO_RENDER};
        for (ours, windows) in [(PLAYBACK_INTERFACE, DEVINTERFACE_AUDIO_RENDER), (RECORDING_INTERFACE, DEVINTERFACE_AUDIO_CAPTURE)] {
            assert_eq!(ours.to_lowercase(), format!("#{{{windows:?}}}").to_lowercase());
        }
    }

    #[test]
    fn device_names_go_there_and_back() {
        let id = "{0.0.0.00000000}.{6bde3f4c-8b8f-4b0a-9a57-000000000001}";
        assert_eq!(unwrap(&wrap(id, eRender)).as_deref(), Some(id));
        assert_eq!(unwrap(&wrap(id, eCapture)).as_deref(), Some(id));
        for odd in ["", "x", "\\\\?\\SWD#MMDEVAPI#", "ééééééééééééééé"] {
            assert_eq!(unwrap(odd), None);
        }
    }

    #[test]
    fn a_program_has_a_name_and_an_icon() {
        let explorer = "C:\\Windows\\explorer.exe";
        assert!(description(explorer).unwrap().contains("Explorer"));
        assert!(icon_png(explorer).unwrap().starts_with(b"\x89PNG"));
        assert_eq!(file_stem("Discord.EXE"), "Discord");
    }
}
