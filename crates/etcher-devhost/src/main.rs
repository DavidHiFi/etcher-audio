//! The device host's program. It has no window; the sign-in task starts `etcher-devhost run --task`.
#![windows_subsystem = "windows"]

use etcher_devhost::host::Host;
use etcher_devhost::store::Store;
use etcher_devhost::{driver, http, log, win};
use serde_json::{json, Value};
use std::net::{Ipv4Addr, TcpListener};
use std::process::ExitCode;
use std::time::Duration;

const TASK: &str = "Etcher device host";
const USAGE: &str = "etcher-devhost run | start | install | state | stop | setup | remove | autostart on|off   [--allow-live]";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let allow_live = args.iter().any(|a| a == "--allow-live");
    args.retain(|a| a != "--allow-live");
    let _ = std::fs::create_dir_all(win::dir());
    let port = std::env::var("ETCHER_DEVHOST_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(http::PORT);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        [] | ["run"] => run(port, allow_live),
        // tried every minute, so a host that crashed comes back
        ["run", "--task"] if win::stopped() || ask(port, "GET", "/state").is_ok() => Ok(String::new()),
        ["run", "--task"] => run(port, allow_live),
        ["start"] => start(port),
        ["install"] => install(port, allow_live),
        ["state"] => ask(port, "GET", "/state").map(|state| state.to_string()),
        ["stop"] => ask(port, "POST", "/stop").map(|_| "stopping".into()),
        ["setup"] => job(port, "/setup", || driver::setup(allow_live)),
        ["remove"] => job(port, "/setup/remove", || {
            let mut store = Store::load(&win::dir().join("devices.json"))?;
            let state = driver::remove(&store.usb_ids(), allow_live)?;
            store.forget_seen()?;
            Ok(state)
        }),
        ["autostart", "on"] => autostart(true, allow_live),
        ["autostart", "off"] => autostart(false, allow_live),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            log!("{args:?}: {error}");
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(port: u16, allow_live: bool) -> Result<String, String> {
    // the port also makes sure there is only one host
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .map_err(|e| format!("Port {port} is taken, so a device host is probably running already: {e}"))?;
    win::set_stopped(false);
    win::stay_awake();
    let host = Host::new(Store::load(&win::dir().join("devices.json"))?, allow_live)?;
    log!("started, version {}", env!("CARGO_PKG_VERSION"));
    if let Err(error) = win::may_change_windows(allow_live) {
        log!("{error}");
    } else if !win::elevated() {
        log!("running without administrator rights: devices cannot be plugged in or renamed");
    }
    let answering = host.clone();
    std::thread::spawn(move || http::serve(listener, move |request| answering.answer(request)));
    host.run();
    // the last reply still has to leave
    std::thread::sleep(Duration::from_millis(200));
    log!("stopped");
    Ok("stopped".into())
}

/// Starts the host through its task, which gives it its rights, and waits until it answers.
fn start(port: u16) -> Result<String, String> {
    win::set_stopped(false);
    if ask(port, "GET", "/state").is_ok() {
        return Ok("running".into());
    }
    schtasks(&["/run", "/tn", TASK])?;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(200));
        if ask(port, "GET", "/state").is_ok() {
            return Ok("running".into());
        }
    }
    Err("Etcher's Windows devices were started but do not answer".into())
}

/// Everything a new PC needs, for the button in Etcher: start at sign-in, start now, add the driver.
/// The driver is added in the background; `/state` tells how that goes.
fn install(port: u16, allow_live: bool) -> Result<String, String> {
    win::may_change_windows(allow_live)?;
    if !win::elevated() {
        let code = win::run_elevated(if allow_live { "install --allow-live" } else { "install" })?;
        return if code == 0 { Ok("installed".into()) } else { Err("Etcher's Windows devices could not be set up. Its record says why.".into()) };
    }
    autostart(true, allow_live)?;
    start(port)?;
    ask(port, "POST", "/setup").map(|_| "installed".into())
}

fn ask(port: u16, method: &str, path: &str) -> Result<Value, String> {
    match http::call(port, method, path, &json!({})) {
        Ok((200, reply)) => Ok(reply),
        Ok((_, reply)) => Err(reply["error"].as_str().unwrap_or("The device host refused").into()),
        Err(error) => Err(format!("The device host is not running: {error}")),
    }
}

/// Has the running host change the driver, as it holds the devices; without one, does it here.
fn job(port: u16, path: &str, here: impl FnOnce() -> Result<driver::State, String>) -> Result<String, String> {
    if http::call(port, "GET", "/state", &json!({})).is_err() {
        return here().map(|state| json!({ "driver": state }).to_string());
    }
    ask(port, "POST", path)?;
    for _ in 0..600 {
        std::thread::sleep(Duration::from_millis(500));
        let state = ask(port, "GET", "/state")?;
        if state["setup"].is_null() {
            return match state["error"].as_str() {
                Some(error) => Err(error.into()),
                None => Ok(json!({ "driver": state["driver"] }).to_string()),
            };
        }
    }
    Err("The driver is still being changed".into())
}

fn schtasks(args: &[&str]) -> Result<String, String> {
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default()).join("System32");
    let done = win::run(system.join("schtasks.exe"), args, Duration::from_secs(20))?;
    if done.code == 0 { Ok(done.output) } else { Err(format!("Windows' task scheduler refused: {}", done.output)) }
}

/// Starts the host at sign-in with administrator rights, which plugging in and naming devices needs.
fn autostart(on: bool, allow_live: bool) -> Result<String, String> {
    win::may_change_windows(allow_live)?;
    if !on {
        return schtasks(&["/delete", "/f", "/tn", TASK]);
    }
    let escape = |s: String| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let variable = |name| std::env::var(name).unwrap_or_default();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Gives Etcher's tracks and returns their own Windows sound devices.</Description></RegistrationInfo>
  <Triggers>
    <LogonTrigger><UserId>{user}</UserId></LogonTrigger>
    <TimeTrigger><Repetition><Interval>PT1M</Interval></Repetition><StartBoundary>2026-01-01T00:00:00</StartBoundary></TimeTrigger>
  </Triggers>
  <Principals><Principal id="A"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="A"><Exec><Command>{exe}</Command><Arguments>run --task{flag}</Arguments></Exec></Actions>
</Task>"#,
        user = escape(format!("{}\\{}", variable("USERDOMAIN"), variable("USERNAME"))),
        exe = escape(exe.display().to_string()),
        flag = if allow_live { " --allow-live" } else { "" },
    );
    let path = win::dir().join("autostart.xml");
    let bytes: Vec<u8> = std::iter::once(0xfeff).chain(xml.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    let result = schtasks(&["/create", "/f", "/tn", TASK, "/xml", &path.to_string_lossy()]);
    let _ = std::fs::remove_file(&path);
    result
}
