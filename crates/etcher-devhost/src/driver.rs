//! The signed usbip-win2 driver that turns our virtual sound cards into Windows devices.

use crate::win::{self, run};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_SizeW, CM_GETIDLIST_FILTER_ENUMERATOR, CR_SUCCESS,
};
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

pub const INSTALLER: &str = "USBip-0.9.8.1-x64.exe";
const INSTALLER_SHA256: &str = "38cad6d4432b52d5bb9409d9ad03b72fdffc4ada4cd3a48fbeca1a2752a8518a";
/// What the installer answers when Windows has to restart first.
const RESTART: i32 = 3010;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Missing,
    Restart,
    Ready,
}

fn folder() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramW6432").or(std::env::var_os("ProgramFiles")).unwrap_or_default()).join("USBip")
}

fn client() -> PathBuf {
    folder().join("usbip.exe")
}

pub fn check() -> State {
    if !client().is_file() {
        return State::Missing;
    }
    match run(client(), &["port"], Duration::from_secs(10)) {
        Ok(done) if done.code == 0 => State::Ready,
        Ok(done) => {
            crate::log!("the driver does not answer: {} {}", done.code, done.output);
            State::Restart
        }
        Err(error) => {
            crate::log!("the driver does not answer: {error}");
            State::Restart
        }
    }
}

/// Plugs one of our devices in. Windows unplugs it when our side of the connection closes.
pub fn attach(server_port: u16, busid: &str, allow_live: bool) -> Result<(), String> {
    win::may_change_windows(allow_live)?;
    let port = server_port.to_string();
    let args = ["--tcp-port", &port, "attach", "--remote", "127.0.0.1", "--bus-id", busid, "--once", "--terse"];
    let done = run(client(), &args, Duration::from_secs(20))?;
    if done.code == 0 { Ok(()) } else { Err(format!("The driver refused it ({}): {}", done.code, done.output)) }
}

fn installer() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("ETCHER_USBIP_SETUP") {
        return Ok(path.into());
    }
    let beside = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name(INSTALLER);
    if beside.is_file() { Ok(beside) } else { Err(format!("{INSTALLER} is not beside the device host")) }
}

/// Installs the driver. Restarts every USB 3 hub, so it only ever runs because someone asked for it.
pub fn setup(allow_live: bool) -> Result<State, String> {
    win::may_change_windows(allow_live)?;
    if !win::elevated() {
        return Err("Installing the driver needs administrator rights".into());
    }
    let path = installer()?;
    // held open for reading only from the check to the end, so what runs is what was checked
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(&path)
        .map_err(|e| format!("{} could not be opened: {e}", path.display()))?;
    let mut bytes = vec![];
    file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let hash: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if hash != INSTALLER_SHA256 {
        return Err(format!("{} is not the driver this was made for", path.display()));
    }
    drop(bytes);
    crate::log!("installing the driver");
    let args = [
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/SP-",
        "/COMPONENTS=main,client",
        "/RESTARTEXITCODE=3010",
    ];
    let done = run(&path, &args, Duration::from_secs(300))?;
    crate::log!("the driver's installer ended with {}", done.code);
    match done.code {
        0 => Ok(check()),
        RESTART => Ok(State::Restart),
        code => Err(format!("The driver's installer failed ({code})")),
    }
}

/// Makes Windows forget all our devices, then takes the driver away.
pub fn remove(ids: &[(u16, u16)], allow_live: bool) -> Result<State, String> {
    win::may_change_windows(allow_live)?;
    if !win::elevated() {
        return Err("Removing the driver needs administrator rights".into());
    }
    let pnputil = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default()).join("System32\\pnputil.exe");
    for instance in ids.iter().flat_map(|&(vendor, product)| remembered(vendor, product)) {
        match run(&pnputil, &["/remove-device", &instance, "/subtree"], Duration::from_secs(30)) {
            Ok(done) => crate::log!("forgot {instance}: {}", done.code),
            Err(error) => crate::log!("{instance} is still remembered: {error}"),
        }
    }
    let uninstaller = folder().join("unins000.exe");
    if uninstaller.is_file() {
        let done = run(&uninstaller, &["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"], Duration::from_secs(300))?;
        crate::log!("the driver's uninstaller ended with {}", done.code);
        // it hands over to a copy of itself
        for _ in 0..150 {
            if !uninstaller.is_file() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    Ok(check())
}

/// Our devices Windows remembers, plugged in or not. The serial is checked too: anyone may test with this USB id.
fn remembered(vendor: u16, product: u16) -> Vec<String> {
    let filter = win::wide(&format!("USB\\VID_{vendor:04X}&PID_{product:04X}"));
    let mut list = vec![];
    unsafe {
        let mut length = 0;
        if CM_Get_Device_ID_List_SizeW(&mut length, PCWSTR(filter.as_ptr()), CM_GETIDLIST_FILTER_ENUMERATOR) != CR_SUCCESS {
            return vec![];
        }
        list.resize(length as usize, 0);
        if CM_Get_Device_ID_ListW(PCWSTR(filter.as_ptr()), &mut list, CM_GETIDLIST_FILTER_ENUMERATOR) != CR_SUCCESS {
            return vec![];
        }
    }
    list.split(|&c| c == 0)
        .map(String::from_utf16_lossy)
        .filter(|id| id.rsplit('\\').next().is_some_and(is_serial))
        .collect()
}

pub fn is_serial(s: &str) -> bool {
    s.len() == 18 && s.starts_with("ET") && s[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_serials_are_ours() {
        assert!(is_serial(&crate::serial("x", crate::Kind::Playback)));
        for other in ["", "ET", "ET0123456789ABCDEG", "5&1234&0&1", "ET0123456789ABCDEF0"] {
            assert!(!is_serial(other), "{other}");
        }
    }
}
