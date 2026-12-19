//! Running processes by exe name, read from a Toolhelp snapshot so no child
//! program ever starts.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

#[derive(Clone, Debug)]
pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub exe: String,
}

pub fn list() -> Vec<Proc> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                out.push(Proc {
                    pid: e.th32ProcessID,
                    parent: e.th32ParentProcessID,
                    exe: String::from_utf16_lossy(&e.szExeFile[..len]),
                });
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// The root process for an exe: the one whose parent is a different program.
/// Electron and Chromium apps play sound from a child process, and capture in
/// tree mode follows children, so the root catches all of it.
pub fn pid_of(exe: &str) -> Option<u32> {
    root_in(&list(), exe)
}

pub fn root_in(all: &[Proc], exe: &str) -> Option<u32> {
    let same: Vec<&Proc> = all.iter().filter(|p| p.exe.eq_ignore_ascii_case(exe)).collect();
    same.iter()
        .find(|p| !same.iter().any(|q| q.pid == p.parent))
        .or(same.first())
        .map(|p| p.pid)
}

/// Each exe's own "File description", read once per exe name. `None` means it
/// has none or Windows would not let us read it, so the tidy file name is used.
fn descs() -> &'static Mutex<HashMap<String, Option<String>>> {
    static D: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    D.get_or_init(Default::default)
}

/// Reads the description of every exe in `all` that has not been read yet.
pub fn learn(all: &[Proc]) {
    let todo: Vec<(String, u32)> = {
        let d = descs().lock().unwrap_or_else(|e| e.into_inner());
        let mut seen = std::collections::HashSet::new();
        all.iter()
            .filter_map(|p| {
                let k = p.exe.to_lowercase();
                (!d.contains_key(&k) && seen.insert(k.clone())).then_some((k, p.pid))
            })
            .collect()
    };
    for (k, pid) in todo {
        let v = exe_path(pid).and_then(|p| file_description(&p)).and_then(|s| tidy_desc(&s));
        descs().lock().unwrap_or_else(|e| e.into_inner()).insert(k, v);
    }
}

/// `friendly`, after reading this one process's description if it is new.
pub fn friendly_for(pid: u32, exe: &str) -> String {
    let k = exe.to_lowercase();
    let known = descs().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&k);
    if !known && pid != 0 {
        learn(&[Proc { pid, parent: 0, exe: exe.to_string() }]);
    }
    friendly(exe)
}

fn exe_path(pid: u32) -> Option<Vec<u16>> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        buf.truncate(len as usize);
        buf.push(0);
        Some(buf)
    }
}

/// The "File description" from an exe's version block, in its own language
/// first, then US English.
fn file_description(path: &[u16]) -> Option<String> {
    unsafe {
        let p = PCWSTR(path.as_ptr());
        let size = GetFileVersionInfoSizeW(p, None);
        if size == 0 {
            return None;
        }
        let mut block = vec![0u8; size as usize];
        GetFileVersionInfoW(p, 0, size, block.as_mut_ptr().cast()).ok()?;
        let query = |sub: &str| -> Option<(*const u8, u32)> {
            let w: Vec<u16> = sub.encode_utf16().chain(std::iter::once(0)).collect();
            let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
            let mut len = 0u32;
            VerQueryValueW(block.as_ptr().cast(), PCWSTR(w.as_ptr()), &mut ptr, &mut len)
                .as_bool()
                .then_some((ptr as *const u8, len))
                .filter(|(p, l)| !p.is_null() && *l > 0)
        };
        let mut langs: Vec<String> = Vec::new();
        if let Some((ptr, len)) = query("\\VarFileInfo\\Translation") {
            let pairs = std::slice::from_raw_parts(ptr as *const u16, (len / 2) as usize);
            for c in pairs.chunks_exact(2) {
                langs.push(format!("{:04x}{:04x}", c[0], c[1]));
            }
        }
        langs.extend(["040904b0".to_string(), "040904e4".to_string()]);
        for l in langs {
            if let Some((ptr, len)) = query(&format!("\\StringFileInfo\\{l}\\FileDescription")) {
                let s = std::slice::from_raw_parts(ptr as *const u16, len as usize);
                let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
                let text = String::from_utf16_lossy(&s[..end]);
                if !text.trim().is_empty() {
                    return Some(text);
                }
            }
        }
        None
    }
}

/// A description worth showing: short, has letters, and names the app rather
/// than the engine it is built on.
fn tidy_desc(s: &str) -> Option<String> {
    let t = s.trim().trim_end_matches('.').trim();
    let low = t.to_lowercase();
    let generic = ["electron", "chromium", "node.js", "nw.js", "application", "app"];
    let ok = !t.is_empty()
        && t.chars().count() <= 40
        && t.chars().any(char::is_alphabetic)
        && !generic.contains(&low.as_str());
    ok.then(|| t.to_string())
}

/// The file name made readable: no ".exe", no "_x64", spaces for `_` and `-`.
fn tidy_stem(stem: &str) -> String {
    let mut s = stem.to_string();
    for tail in ["_x64", "-x64", "_x86", "-x86", "_64", "-64", "_32", "-32"] {
        if s.to_lowercase().ends_with(tail) && s.len() > tail.len() {
            s.truncate(s.len() - tail.len());
        }
    }
    let s = s.replace(['_', '-'], " ");
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => stem.to_string(),
    }
}

/// The name people know an app by.
pub fn friendly(exe: &str) -> String {
    let stem = exe.strip_suffix(".exe").or(exe.strip_suffix(".EXE")).unwrap_or(exe);
    let known = [
        ("spotify", "Spotify"),
        ("tidal", "TIDAL"),
        ("dopamine", "Dopamine"),
        ("discord", "Discord"),
        ("obs64", "OBS Studio"),
        ("obs32", "OBS Studio"),
        ("chrome", "Chrome"),
        ("msedge", "Edge"),
        ("msedgewebview2", "Edge WebView"),
        ("firefox", "Firefox"),
        ("zen", "Zen Browser"),
        ("steam", "Steam"),
        ("steamwebhelper", "Steam"),
        ("vlc", "VLC"),
        ("mpv", "mpv"),
        ("soundcloud", "SoundCloud"),
        ("directpipe", "DirectPipe"),
        ("explorer", "Windows Explorer"),
        ("streamdeck", "Stream Deck"),
        ("t3code", "T3 Code"),
        ("telegram", "Telegram"),
        ("whatsapp", "WhatsApp"),
        ("teams", "Teams"),
        ("ms-teams", "Teams"),
        ("zoom", "Zoom"),
        ("audiodg", "Windows Audio"),
    ];
    let low = stem.to_lowercase();
    if let Some((_, n)) = known.iter().find(|(k, _)| *k == low) {
        return n.to_string();
    }
    let key = exe.to_lowercase();
    if let Some(Some(d)) = descs().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return d.clone();
    }
    tidy_stem(stem)
}

#[cfg(test)]
mod tests {
    use super::{friendly, root_in, tidy_desc, Proc};

    #[test]
    fn names_read_like_people_say_them() {
        assert_eq!(friendly("spotify.exe"), "Spotify");
        assert_eq!(friendly("obs64.exe"), "OBS Studio");
        assert_eq!(friendly("foobar2000.exe"), "Foobar2000");
        assert_eq!(friendly("vbaudiomatrixcoconut_x64.exe"), "Vbaudiomatrixcoconut");
        assert_eq!(friendly("windhawk-mod.exe"), "Windhawk mod");
        assert_eq!(friendly("crashpad_handler.exe"), "Crashpad handler");
    }

    #[test]
    fn descriptions_name_the_app_not_the_engine() {
        assert_eq!(tidy_desc(" VB-Audio Matrix. ").as_deref(), Some("VB-Audio Matrix"));
        assert_eq!(tidy_desc("Electron"), None);
        assert_eq!(tidy_desc(""), None);
        assert_eq!(tidy_desc("1.0.0.0"), None);
    }

    #[test]
    fn reads_this_programs_own_description() {
        let me = std::env::current_exe().unwrap();
        let w: Vec<u16> = me.as_os_str().to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
        // Test exes carry no version block; this only proves the call is safe on one.
        let _ = super::file_description(&w);
    }

    #[test]
    fn picks_the_root_process() {
        let p = |pid, parent, exe: &str| Proc { pid, parent, exe: exe.into() };
        let all = vec![p(30, 10, "Discord.exe"), p(10, 4, "Discord.exe"), p(31, 10, "Discord.exe")];
        assert_eq!(root_in(&all, "discord.exe"), Some(10));
        assert_eq!(root_in(&all, "spotify.exe"), None);
    }
}
