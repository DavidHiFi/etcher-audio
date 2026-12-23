//! Small Windows helpers.

use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::timeBeginPeriod;
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_OPTION_VOLATILE,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    AvSetMmThreadCharacteristicsW, GetCurrentProcess, OpenProcessToken, ProcessPowerThrottling, SetProcessInformation,
    CREATE_NO_WINDOW, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, PROCESS_POWER_THROTTLING_STATE,
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Text up to the first zero.
pub fn text(wide: &[u16]) -> String {
    String::from_utf16_lossy(&wide[..wide.iter().position(|&c| c == 0).unwrap_or(wide.len())])
}

const STOPPED: windows::core::PCWSTR = w!("Software\\EtcherDeviceHostStopped");

/// Remembers that the host was stopped on purpose, so its task does not start it again. Windows forgets this key
/// at sign-out.
pub fn set_stopped(stopped: bool) {
    unsafe {
        if stopped {
            let mut key = HKEY::default();
            let made = RegCreateKeyExW(HKEY_CURRENT_USER, STOPPED, 0, None, REG_OPTION_VOLATILE, KEY_READ, None, &mut key, None);
            if made.is_ok() {
                let _ = RegCloseKey(key);
            }
        } else {
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, STOPPED);
        }
    }
}

pub fn stopped() -> bool {
    unsafe {
        let mut key = HKEY::default();
        let there = RegOpenKeyExW(HKEY_CURRENT_USER, STOPPED, 0, KEY_READ, &mut key).is_ok();
        if there {
            let _ = RegCloseKey(key);
        }
        there
    }
}

pub fn init_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/// Puts the calling thread in Windows' audio class, so a busy machine does not hold it up.
pub fn audio_thread() {
    unsafe {
        let _ = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut 0);
    }
}

/// Millisecond timers and full speed for a process that never has a window.
pub fn stay_awake() {
    unsafe {
        timeBeginPeriod(1);
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
            StateMask: 0,
        };
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            std::mem::size_of_val(&state) as u32,
        );
    }
}

pub fn elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let (mut elevation, mut size) = (TOKEN_ELEVATION::default(), 0);
        let read = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        );
        let _ = CloseHandle(token);
        read.is_ok() && elevation.TokenIsElevated != 0
    }
}

/// Runs this program again with administrator rights, after Windows asks, and waits for its exit code.
pub fn run_elevated(arguments: &str) -> Result<u32, String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_CANCELLED;
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    let exe = wide(&std::env::current_exe().map_err(|e| e.to_string())?.to_string_lossy());
    let arguments = wide(arguments);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info).map_err(|e| {
            if e.code() == ERROR_CANCELLED.to_hresult() { "Windows was told no, so nothing changed".into() } else { e.message() }
        })?;
        let mut code = 1;
        WaitForSingleObject(info.hProcess, INFINITE);
        let read = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        read.map(|_| code).map_err(|e| e.message())
    }
}

pub struct Finished {
    pub code: i32,
    pub output: String,
}

/// Runs a console program without a window and ends it if it takes too long.
pub fn run(program: impl AsRef<std::ffi::OsStr>, args: &[&str], timeout: Duration) -> Result<Finished, String> {
    let mut child = Command::new(&program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{} did not start: {e}", program.as_ref().to_string_lossy()))?;
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let readers = [
        std::thread::spawn(move || {
            let mut bytes = vec![];
            let _ = out.read_to_end(&mut bytes);
            bytes
        }),
        std::thread::spawn(move || {
            let mut bytes = vec![];
            let _ = err.read_to_end(&mut bytes);
            bytes
        }),
    ];
    let end = Instant::now() + timeout;
    let code = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status.code().unwrap_or(-1),
            None if Instant::now() > end => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{} took longer than {} s", program.as_ref().to_string_lossy(), timeout.as_secs()));
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let output = readers.map(|r| String::from_utf8_lossy(&r.join().unwrap_or_default()).trim().to_owned()).join("\n");
    Ok(Finished { code, output: output.trim().to_owned() })
}

/// Where the host keeps its list of devices and its log.
pub fn dir() -> PathBuf {
    std::env::var_os("ETCHER_DEVHOST_DIR").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Etcher").join("devhost")
    })
}

const LOG_BYTES: u64 = 512 * 1024;

pub fn log_line(line: &str) {
    static LOCK: Mutex<()> = Mutex::new(());
    let _one = LOCK.lock();
    let t = unsafe { GetLocalTime() };
    let path = dir().join("devhost.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_BYTES) {
        let _ = std::fs::rename(&path, path.with_extension("old.log"));
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(
            file,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} {line}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
        );
    }
}

/// SHA-256 of the lower-case name of the PC this is built on. Its sound stays as it is without `--allow-live`.
const LIVE_PC: &str = "8bdb247a2a76e166450e193f185f0deeceedee6550589de2cd964e7ce36c9de6";

fn fingerprint(name: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(name.to_lowercase()).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn may_change_windows(allow_live: bool) -> Result<(), String> {
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    if !allow_live && fingerprint(&name) == LIVE_PC {
        return Err(format!("{name} is protected: start the device host with --allow-live to let it change this PC"));
    }
    Ok(())
}
