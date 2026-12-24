#Requires -Version 7.0
<#
.SYNOPSIS
  Swaps the installed Etcher for the rebuild, and back again.
.DESCRIPTION
  -Plan (default)     Reads only. Says what would happen.
  -Apply              Backs up, swaps, checks; goes back by itself if a check fails.
  -Undo <folder>      Puts everything back from a backup folder. Safe to run again,
                      and works if -Apply stopped halfway.
  -Devices            Also install the Windows sound driver. Off by default: it
                      restarts every USB 3 port once. Needs -IUnderstandUsb.
  VB-Matrix is never removed or stopped.
#>
[CmdletBinding()]
param(
    [switch]$Plan,
    [switch]$Apply,
    [string]$Undo,
    [string]$Source,
    [string]$BackupRoot,
    [switch]$Devices,
    [switch]$IUnderstandUsb,
    # Swap even if nothing is playing (the sound check then only proves routing is on).
    [switch]$AllowSilent
)

Set-StrictMode -Version 3.0
$ErrorActionPreference = 'Stop'

$Port        = 8768
$Base        = "http://127.0.0.1:$Port"
$DevicesBase = 'http://127.0.0.1:8771'
$Headers     = @{ 'X-Etcher' = '1' }
$AppDir      = Join-Path $env:LOCALAPPDATA 'Programs\Etcher'
$DataDir     = Join-Path $env:APPDATA 'Etcher'
$DevhostDir  = if ($env:ETCHER_DEVHOST_DIR) { $env:ETCHER_DEVHOST_DIR } else { Join-Path $env:LOCALAPPDATA 'Etcher\devhost' }
$PluginRoot  = Join-Path $env:APPDATA 'Elgato\StreamDeck\Plugins'
$SafeDevDir  = Join-Path $env:ProgramFiles 'Etcher'
$RunKey      = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$RunName     = 'Etcher'
$UsbClass    = 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{36fc9e60-c465-11cf-8056-444553540000}'
$UsbipExe    = Join-Path ($env:ProgramW6432 ?? $env:ProgramFiles) 'USBip\usbip.exe'
$SetupName   = 'USBip-0.9.8.1-x64.exe'
$SetupSha    = '38cad6d4432b52d5bb9409d9ad03b72fdffc4ada4cd3a48fbeca1a2752a8518a'
$DevTask     = 'Etcher device host'
$NewLauncher = 'Launch-Etcher-engine.vbs'
$PrefKeys    = [ordered]@{
    'endpoints'    = 'HKCU\Software\Microsoft\Multimedia\Audio\DefaultEndpoint'
    'policyconfig' = 'HKCU\Software\Microsoft\Internet Explorer\LowRegistry\Audio\PolicyConfig'
}
if (-not $Source)     { $Source = Join-Path $PSScriptRoot '..\target\release' }
if (-not $BackupRoot) { $BackupRoot = Join-Path $env:LOCALAPPDATA 'Etcher-swap' }

function Say([string]$Text) { Write-Host $Text }

# ---------------------------------------------------------------- engine
function Invoke-Engine([string]$Path, [string]$Method = 'Get', [int]$TimeoutSec = 20) {
    Invoke-RestMethod -Uri "$Base$Path" -Method $Method -Headers $Headers -TimeoutSec $TimeoutSec
}
function Test-Engine { try { [void](Invoke-Engine '/app/state' -TimeoutSec 5); $true } catch { $false } }
function Wait-Until([scriptblock]$Condition, [int]$Seconds) {
    $end = (Get-Date).AddSeconds($Seconds)
    do { try { if (& $Condition) { return $true } } catch {}; Start-Sleep -Milliseconds 700 } while ((Get-Date) -lt $end)
    $false
}
function Get-Field($Object, [string]$Name) {
    if ($null -ne $Object -and $Object.PSObject.Properties[$Name]) { $Object.$Name } else { $null }
}
function Measure-Steps($List) {
    $n = 0
    foreach ($e in @($List)) {
        if ($null -eq $e) { continue }
        $n++
        $inner = Get-Field $e 'effects'
        if ($inner) { $n += Measure-Steps $inner }
    }
    $n
}
function Get-Snapshot {
    $s = Invoke-Engine '/app/session'
    $fx = Invoke-Engine '/app/fx'
    $state = Invoke-Engine '/app/state'
    $chains = Get-Field $fx 'chains'
    # One chain comes back as one object, not a list. Keep it as one chain.
    if ($null -eq $chains) { $chains = @() }
    elseif ($chains -isnot [array]) { $chains = @($chains) }
    $steps = 0
    foreach ($c in @($chains)) { $steps += Measure-Steps (Get-Field $c 'effects') }
    [pscustomobject]@{
        tracks  = @($s.session.tracks).Count
        returns = @($s.session.returns).Count
        chains  = @($chains).Count
        steps   = $steps
        file    = [string](Get-Field $s 'file')
        routing = [bool]$state.routing.running
        live    = @(@($s.live.strips) | Where-Object state -EQ 'live' | ForEach-Object id)
    }
}
# Strips that carried sound at any point during the watch.
function Get-Sounding([int]$Seconds) {
    $seen = @{}
    $end = (Get-Date).AddSeconds($Seconds)
    do {
        foreach ($t in @((Invoke-Engine '/app/session').live.strips)) {
            if ((@($t.peak) | Measure-Object -Maximum).Maximum -gt 0.001) { $seen[[string]$t.id] = $true }
        }
        Start-Sleep -Milliseconds 500
    } while ((Get-Date) -lt $end)
    @($seen.Keys)
}
function Get-RouteCount {
    $f = Join-Path $DataDir 'routing.json'
    if (-not (Test-Path -LiteralPath $f)) { return 0 }
    @((Get-Content -LiteralPath $f -Raw -Encoding utf8 | ConvertFrom-Json).routes).Count
}

# ---------------------------------------------------------------- processes
function Test-Under([string]$Path, [string]$Dir) {
    if (-not $Path -or -not $Dir) { return $false }
    $root = [IO.Path]::GetFullPath($Dir).TrimEnd('\')
    $full = [IO.Path]::GetFullPath($Path)
    $full.Equals($root, [StringComparison]::OrdinalIgnoreCase) -or $full.StartsWith($root + '\', [StringComparison]::OrdinalIgnoreCase)
}
function Initialize-Proc {
    if ('EtcherSwap.Proc' -as [type]) { return }
    Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
namespace EtcherSwap {
  public static class Proc {
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
    [DllImport("kernel32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
    static extern bool QueryFullProcessImageName(IntPtr h, int flags, StringBuilder name, ref int size);
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr h);
    public static string Image(int pid) {
      IntPtr h = OpenProcess(0x1000, false, pid);
      if (h == IntPtr.Zero) return null;
      try {
        var sb = new StringBuilder(1024);
        int n = sb.Capacity;
        return QueryFullProcessImageName(h, 0, sb, ref n) ? sb.ToString() : null;
      } finally { CloseHandle(h); }
    }
  }
}
'@
}
function Get-EtcherProcess {
    Initialize-Proc
    Get-CimInstance Win32_Process -Filter "Name='Etcher.exe' OR Name='etcher-cli.exe' OR Name='etcher-ui.exe' OR Name='etcher-devhost.exe' OR Name='etcher-devices.exe'" |
        ForEach-Object {
            $path = $_.ExecutablePath
            if (-not $path) { $path = [EtcherSwap.Proc]::Image([int]$_.ProcessId) }
            [pscustomobject]@{ ProcessId = $_.ProcessId; Name = $_.Name; ExecutablePath = $path; CommandLine = $_.CommandLine }
        }
}
function Get-OwnProcess([string]$Name) {
    @(Get-EtcherProcess | Where-Object { $_.Name -eq $Name -and (Test-Under $_.ExecutablePath $AppDir) })
}
function Get-PortOwner([int]$Number) {
    $c = Get-NetTCPConnection -State Listen -LocalPort $Number -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($c) { (Get-Process -Id $c.OwningProcess -ErrorAction SilentlyContinue).Name }
}
function Test-Matrix { [bool](Get-Process -Name 'VBAudioMatrix*' -ErrorAction SilentlyContinue) }

# ---------------------------------------------------------------- Windows sound choices
function Initialize-Sound {
    if ('EtcherSwap.Sound' -as [type]) { return }
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
namespace EtcherSwap {
  [ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")] class Enumerator {}
  [Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  interface IEnumerator {
    int EnumAudioEndpoints(int flow, int mask, out IntPtr list);
    [PreserveSig] int GetDefaultAudioEndpoint(int flow, int role, out IDevice device);
  }
  [Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  interface IDevice {
    int Activate(ref Guid iid, int context, IntPtr args, out IntPtr result);
    int OpenPropertyStore(int access, out IntPtr store);
    [PreserveSig] int GetId([MarshalAs(UnmanagedType.LPWStr)] out string id);
  }
  [ComImport, Guid("870af99c-171d-4f9e-af0d-e63df40c2bc9")] class PolicyClient {}
  [Guid("f8679f50-850a-41cf-9c72-430f290290c8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  interface IPolicyConfig {
    void M0(); void M1(); void M2(); void M3(); void M4(); void M5(); void M6(); void M7(); void M8(); void M9();
    [PreserveSig] int SetDefaultEndpoint([MarshalAs(UnmanagedType.LPWStr)] string id, int role);
  }
  public static class Sound {
    public static string Get(int flow, int role) {
      IDevice d; string id;
      if (((IEnumerator)new Enumerator()).GetDefaultAudioEndpoint(flow, role, out d) != 0) return null;
      return d.GetId(out id) == 0 ? id : null;
    }
    public static int Set(string id, int role) { return ((IPolicyConfig)new PolicyClient()).SetDefaultEndpoint(id, role); }
  }
}
'@
}
function Get-DefaultDevice {
    Initialize-Sound
    foreach ($flow in 0, 1) { foreach ($role in 0, 1, 2) {
        [pscustomobject]@{ flow = $flow; role = $role; id = [EtcherSwap.Sound]::Get($flow, $role) }
    } }
}
function Invoke-Reg([string[]]$Arguments) {
    # ArgumentList quotes each value itself. Quoting here as well breaks a folder name that contains a space.
    $psi = [Diagnostics.ProcessStartInfo]::new((Join-Path $env:SystemRoot 'System32\reg.exe'))
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    foreach ($a in $Arguments) { [void]$psi.ArgumentList.Add($a) }
    $p = [Diagnostics.Process]::Start($psi)
    if (-not $p.WaitForExit(60000)) { try { $p.Kill() } catch {}; throw "reg $($Arguments[0]) did not finish" }
    if ($p.ExitCode -ne 0) { throw "reg $($Arguments[0]) failed ($($p.ExitCode))" }
}
function Export-Pref([string]$Folder) {
    foreach ($name in $PrefKeys.Keys) {
        if (Test-Path -LiteralPath "Registry::$($PrefKeys[$name] -replace '^HKCU', 'HKEY_CURRENT_USER')") {
            Invoke-Reg @('export', $PrefKeys[$name], (Join-Path $Folder "$name.reg"), '/y')
        }
    }
}
function Restore-Sound($Journal, [string]$Folder) {
    Initialize-Sound
    foreach ($d in $Journal.defaults) {
        if ($d.id -and [EtcherSwap.Sound]::Get($d.flow, $d.role) -ne $d.id) {
            $hr = [EtcherSwap.Sound]::Set($d.id, $d.role)
            if ($hr -ne 0) { Say "  WARNING: could not restore a default sound device (flow $($d.flow), role $($d.role), code $hr)" }
        }
    }
    $now = Join-Path $Folder ('prefs-before-undo-' + (Get-Date -Format 'HHmmss'))
    [void](New-Item -ItemType Directory -Force $now)
    Export-Pref $now
    foreach ($name in $PrefKeys.Keys) {
        $saved = Join-Path $Folder "$name.reg"
        $current = Join-Path $now "$name.reg"
        if (-not (Test-Path -LiteralPath $saved)) { continue }
        if ((Test-Path -LiteralPath $current) -and (Get-FileHash -LiteralPath $saved).Hash -eq (Get-FileHash -LiteralPath $current).Hash) { continue }
        if (Test-Path -LiteralPath $current) { Invoke-Reg @('delete', $PrefKeys[$name], '/f') }
        Invoke-Reg @('import', $saved)
    }
}

# ---------------------------------------------------------------- files
function Get-ProgramFileList {
    # Old "*.bak-*" copies are never touched, so they are not copied.
    Get-ChildItem -LiteralPath $AppDir -Recurse -File -Force |
        Where-Object { $_.Name -notlike '*.bak-*' -and $_.FullName -notlike '*\_swap-displaced\*' }
}
function Get-Size($Files) { if (-not $Files) { return [long]0 }; [long](($Files | Measure-Object Length -Sum).Sum) }
function Get-TreeSize([string]$Path) { if (Test-Path -LiteralPath $Path) { Get-Size (Get-ChildItem -LiteralPath $Path -Recurse -File -Force) } else { 0 } }
function Copy-Tree([string]$From, [string]$To) {
    if (-not (Test-Path -LiteralPath $From)) { return }
    foreach ($f in Get-ChildItem -LiteralPath $From -Recurse -File -Force) {
        $dest = Join-Path $To ([IO.Path]::GetRelativePath($From, $f.FullName))
        [void](New-Item -ItemType Directory -Force (Split-Path $dest))
        Copy-Item -LiteralPath $f.FullName -Destination $dest -Force
    }
}
# Renaming works on a running program; overwriting does not.
function Move-Aside([string]$Path, [string]$Aside) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    [void](New-Item -ItemType Directory -Force $Aside)
    Move-Item -LiteralPath $Path -Destination (Join-Path $Aside ("{0}.{1}" -f (Split-Path $Path -Leaf), [guid]::NewGuid().ToString('n').Substring(0, 6))) -Force
}
function Install-File([string]$From, [string]$To, [string]$Aside) {
    if ((Test-Path -LiteralPath $To) -and (Get-FileHash -LiteralPath $From).Hash -eq (Get-FileHash -LiteralPath $To).Hash) { return }
    Move-Aside $To $Aside
    [void](New-Item -ItemType Directory -Force (Split-Path $To))
    Copy-Item -LiteralPath $From -Destination $To
}
function Save-Journal($Journal, [string]$Folder) {
    $tmp = Join-Path $Folder 'journal.tmp'
    $Journal | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $tmp -Encoding utf8
    Move-Item -LiteralPath $tmp -Destination (Join-Path $Folder 'journal.json') -Force
}

# ---------------------------------------------------------------- what is installed
function Get-RunValue {
    $p = Get-ItemProperty -LiteralPath $RunKey -Name $RunName -ErrorAction SilentlyContinue
    if ($p) { [string]$p.$RunName } else { $null }
}
function Get-Plugin {
    Get-ChildItem -LiteralPath $PluginRoot -Directory -Filter '*.etcher.sdPlugin' -ErrorAction SilentlyContinue | Select-Object -First 1
}
function Get-PluginVersion([string]$Folder) {
    $m = Join-Path $Folder 'manifest.json'
    if (Test-Path -LiteralPath $m) { (Get-Content -LiteralPath $m -Raw -Encoding utf8 | ConvertFrom-Json).Version } else { 'none' }
}
function Get-Shortcut {
    $shell = New-Object -ComObject WScript.Shell
    $old = Join-Path $AppDir 'Etcher.exe'
    foreach ($root in [Environment]::GetFolderPath('Programs'), [Environment]::GetFolderPath('CommonPrograms'), [Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Startup')) {
        foreach ($l in Get-ChildItem -LiteralPath $root -Recurse -Filter '*.lnk' -ErrorAction SilentlyContinue) {
            if ($shell.CreateShortcut($l.FullName).TargetPath -eq $old) { $l.FullName }
        }
    }
}
function Get-NewBuild {
    $bin = @{}
    foreach ($name in 'etcher-cli.exe', 'etcher-ui.exe', 'etcher-devhost.exe', 'etcher-devices.exe') {
        $p = Join-Path $Source $name
        if (Test-Path -LiteralPath $p) { $bin[$name] = (Resolve-Path -LiteralPath $p).Path }
    }
    $deckRoot = Join-Path $PSScriptRoot '..\streamdeck'
    $plugin = Get-ChildItem -LiteralPath (Join-Path $deckRoot 'plugin') -Directory -Filter '*.etcher.sdPlugin' -ErrorAction SilentlyContinue | Select-Object -First 1
    $deckExe = @((Join-Path $deckRoot 'target\release\etcher-deck.exe'), (Join-Path $Source 'etcher-deck.exe'),
        $(if ($plugin) { Join-Path $plugin.FullName 'bin\etcher-deck.exe' })) |
        Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
    $setup = @($env:ETCHER_USBIP_SETUP, (Join-Path $Source $SetupName)) | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
    [pscustomobject]@{ bin = $bin; plugin = $plugin; deckExe = $deckExe; setup = $setup }
}
function Get-Need {
    $plugin = Get-Plugin
    $build = Get-NewBuild
    $need = (Get-Size (Get-ProgramFileList)) + 2 * (Get-TreeSize $DataDir) + (Get-TreeSize $DevhostDir)
    if ($plugin) { $need += Get-TreeSize $plugin.FullName }
    foreach ($p in $build.bin.Values) { $need += 2 * (Get-Item -LiteralPath $p).Length }
    [long]($need + 200MB)
}
function Get-Free([string]$Path) { [IO.DriveInfo]::new([IO.Path]::GetPathRoot([IO.Path]::GetFullPath($Path))).AvailableFreeSpace }
function Test-Admin { ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) }
function Get-UsbFilter {
    $class = Get-ItemProperty -LiteralPath $UsbClass -Name UpperFilters -ErrorAction SilentlyContinue
    $hubs = @(Get-ChildItem 'HKLM:\SYSTEM\CurrentControlSet\Enum\USB\ROOT_HUB*\*' -ErrorAction SilentlyContinue | ForEach-Object {
        $v = Get-ItemProperty -LiteralPath $_.PSPath -Name UpperFilters -ErrorAction SilentlyContinue
        if ($v) { [pscustomobject]@{ key = $_.Name; value = @($v.UpperFilters) } }
    })
    [pscustomobject]@{ classPresent = [bool]$class; class = @(if ($class) { $class.UpperFilters }); hubs = $hubs }
}
function Show-UsbRecovery($Filter) {
    $was = if ($Filter.classPresent) { $Filter.class -join ', ' } else { '(the value did not exist)' }
    Say ''
    Say 'IF USB PORTS DO NOT COME BACK (unlikely):'
    Say '  1. Use remote access, a PS/2 keyboard, or Safe Mode / the recovery screen (power off 3 times during start).'
    Say "  2. Open regedit at: $($UsbClass -replace '^HKLM:', 'HKEY_LOCAL_MACHINE')"
    Say "     Set UpperFilters back to: $was   (delete the value if it did not exist)"
    $hubs = @($Filter.hubs)
    if ($hubs.Count) {
        Say '     Each USB hub that had its own UpperFilters, same value, same place:'
        foreach ($h in $hubs) {
            if ($h -and $h.key) { Say "       $($h.key)  =  $($h.value -join ', ')" }
        }
    } else { Say '     No USB hub had its own UpperFilters.' }
    Say '     From the recovery screen, load the SYSTEM hive and use ControlSet001 in the same path.'
    Say '  3. Restart. The saved copy is usb-filters.json / usb-class.reg in the backup folder.'
    Say ''
}

# ---------------------------------------------------------------- checks
$Checks = @(
    'The old Etcher answers, VB-Matrix is running, and (unless -AllowSilent) something is playing'
    'Every needed new program exists, and there is enough free disk'
    'The old Etcher closes by itself (never forced); if not, nothing is changed'
    "The new engine (etcher-cli) is what answers on port $Port, and the new window stays open"
    'Same open set file; same number of tracks, returns, effect chains, effect steps and routes'
    'Routing is on, every strip that was live is live again, and sound is moving on a strip that had it'
    'No saved file was rejected (no new "broken-*" file)'
)

function Show-Plan {
    Say 'PLAN (nothing is changed)'
    Say ''
    Say 'Running now:'
    $procs = @(Get-EtcherProcess)
    if (-not $procs) { Say '  no Etcher programs' }
    foreach ($p in $procs) { Say "  $($p.Name) (process $($p.ProcessId)) from $($p.ExecutablePath)" }
    Say "  VB-Matrix: $(if (Test-Matrix) { 'running (stays running)' } else { 'NOT running' })"
    Say "  Port ${Port}: $((Get-PortOwner $Port) ?? 'nothing')   Port 8771: $((Get-PortOwner 8771) ?? 'nothing')"
    Say "  Sign-in start: $((Get-RunValue) ?? '(none)')"
    $plugin = Get-Plugin
    Say "  Stream Deck plug-in: $(if ($plugin) { 'version ' + (Get-PluginVersion $plugin.FullName) } else { 'not installed' })"
    if (Test-Engine) {
        $s = Get-Snapshot
        Say "  Set: $($s.tracks) tracks, $($s.returns) returns, $($s.chains) effect chains, $($s.steps) effect steps, $(Get-RouteCount) routes"
        Say "  Routing on: $($s.routing). Live strips: $($s.live.Count). Carrying sound just now: $(@(Get-Sounding 3).Count)"
    } else { Say '  Engine does not answer: -Apply would refuse to start.' }
    Say "  Default sound devices recorded: $(@(Get-DefaultDevice | Where-Object id).Count) of 6"

    $build = Get-NewBuild
    Say ''
    Say 'Would stop: the old Etcher only (it is asked to quit, which saves first).'
    Say "Would back up to: $(Join-Path $BackupRoot '<date-time>')"
    Say '  program folder (without the old *.bak-* copies), saved data, device host data, Stream Deck plug-in,'
    Say '  sign-in entry, Start menu shortcuts, default sound devices and per-program sound picks.'
    Say "Would copy into $AppDir from $([IO.Path]::GetFullPath($Source)):"
    foreach ($n in 'etcher-cli.exe', 'etcher-ui.exe', 'etcher-devhost.exe', 'etcher-devices.exe') {
        Say "  $n  $(if ($build.bin[$n]) { 'found' } else { 'MISSING' + $(if ($n -in 'etcher-cli.exe', 'etcher-ui.exe') { ' (required)' } else { ' (skipped)' }) })"
    }
    Say "  Stream Deck plug-in  $(if ($build.plugin -and $build.deckExe) { 'found, version ' + (Get-PluginVersion $build.plugin.FullName) } else { 'not built: installed plug-in stays' })"
    Say '  Old Etcher.exe would be moved aside so two engines can never run at once.'
    Say "Would start: etcher-cli (hidden, MIDI on) and etcher-ui. Sign-in start would point at $NewLauncher."
    $links = @(Get-Shortcut)
    Say "Would point these shortcuts at the new window: $(if ($links) { ($links | ForEach-Object { Split-Path $_ -Leaf }) -join ', ' } else { 'none' })"
    Say ''
    Say ('Disk needed: about {0:N0} MB. Free: {1:N0} MB.' -f ((Get-Need) / 1MB), ((Get-Free $BackupRoot) / 1MB))
    Say ''
    Say 'Checks:'
    $Checks | ForEach-Object { Say "  - $_" }
    Say '  Any failure after the old Etcher closed: everything goes back by itself.'
    Say ''
    if (-not $Devices) { Say 'Sound driver: not installed (add -Devices -IUnderstandUsb to -Apply for that).'; return }
    $f = Get-UsbFilter
    Say 'Sound driver (-Devices): restarts every USB 3 port once. Audio interface, keyboard and mouse drop for a few seconds.'
    Say "  Driver present now: $(Test-Path -LiteralPath $UsbipExe)"
    Say "  USB UpperFilters now: $(if ($f.classPresent) { $f.class -join ', ' } else { 'not set' }); root hubs with their own: $($f.hubs.Count)"
    Say "  Driver installer $SetupName : $(if ($build.setup) { 'found' } else { 'MISSING' })"
    Say "  Device host would be copied to $SafeDevDir (admin-only) and run from there. Needs an administrator shell."
    Show-UsbRecovery $f
}

# ---------------------------------------------------------------- undo
function Stop-NewProgram {
    if ((Get-PortOwner $Port) -eq 'etcher-cli') { try { [void](Invoke-Engine '/app/session/save' Post) } catch {} }
    $targets = @(Get-OwnProcess 'etcher-ui.exe') + @(Get-OwnProcess 'etcher-devhost.exe') +
        @(Get-OwnProcess 'etcher-devices.exe') +
        @(Get-OwnProcess 'etcher-cli.exe' | Where-Object { -not $_.CommandLine -or $_.CommandLine -match '\bserve\b' })
    foreach ($p in $targets) { Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue }
    if (-not (Wait-Until { (Get-PortOwner $Port) -ne 'etcher-cli' } 20)) { throw 'the new engine would not stop' }
}
function Invoke-DevHost([string]$Exe, [string]$Command) {
    $p = Start-Process -FilePath $Exe -ArgumentList $Command, '--allow-live' -WindowStyle Hidden -PassThru
    if (-not $p.WaitForExit(300000)) { throw "device host '$Command' did not finish in 5 minutes" }
    if ($p.ExitCode -ne 0) { throw "device host '$Command' failed ($($p.ExitCode))" }
}
function Restore-UsbFilters($Saved) {
    if (-not $Saved) { return }
    $now = Get-UsbFilter
    if (($now.class -join '|') -ne (@($Saved.class) -join '|')) {
        if ($Saved.classPresent) { Set-ItemProperty -LiteralPath $UsbClass -Name UpperFilters -Type MultiString -Value ([string[]]@($Saved.class)) }
        else { Remove-ItemProperty -LiteralPath $UsbClass -Name UpperFilters -ErrorAction SilentlyContinue }
        Say '  USB class UpperFilters put back to the saved value.'
    }
    foreach ($h in @($Saved.hubs)) {
        if (-not $h -or -not $h.key) { continue }
        $path = ([string]$h.key) -replace '^HKEY_LOCAL_MACHINE\\', 'HKLM:\' -replace '^HKEY_CURRENT_USER\\', 'HKCU:\'
        if (-not (Test-Path -LiteralPath $path)) { Say '  WARNING: a saved USB hub key is gone, so its filter was left.'; continue }
        $cur = Get-ItemProperty -LiteralPath $path -Name UpperFilters -ErrorAction SilentlyContinue
        $have = @(if ($cur) { $cur.UpperFilters })
        $want = @($h.value | Where-Object { $_ })
        if (($have -join '|') -eq ($want -join '|')) { continue }
        if ($want.Count) { Set-ItemProperty -LiteralPath $path -Name UpperFilters -Type MultiString -Value ([string[]]$want) }
        else { Remove-ItemProperty -LiteralPath $path -Name UpperFilters -ErrorAction SilentlyContinue }
        Say '  One USB hub UpperFilters put back to the saved value.'
    }
}
function Undo-Devices($Journal) {
    $d = $Journal.devices
    if (-not $d -or -not $d.attempted -or $d.driverBefore) { return }
    if (-not (Test-Admin)) { throw 'removing the sound driver needs an administrator shell; run -Undo again from one' }
    Show-UsbRecovery $d.filters
    $exe = Join-Path $SafeDevDir 'etcher-devhost.exe'
    if (Test-Path -LiteralPath $exe) {
        Say '  Removing the sound driver. USB ports restart once.'
        if (Test-Path -LiteralPath $UsbipExe) { try { Invoke-DevHost $exe 'remove' } catch { Say "  device host remove: $_" } }
        if (-not $d.taskBefore) { try { Invoke-DevHost $exe 'autostart off' } catch { Say "  device host autostart: $_" } }
        try { Invoke-DevHost $exe 'stop' } catch {}
    }
    if (Test-Path -LiteralPath $UsbipExe) { Say '  WARNING: the driver still looks installed; USB settings left as they are.'; return }
    Restore-UsbFilters $d.filters
}
function Test-SameFile([string]$Left, [string]$Right) {
    $l = Test-Path -LiteralPath $Left
    $r = Test-Path -LiteralPath $Right
    if ($l -ne $r) { return $false }
    if (-not $l) { return $true }
    (Get-FileHash -LiteralPath $Left).Hash -eq (Get-FileHash -LiteralPath $Right).Hash
}
function Test-DataRestored([string]$Folder) {
    $saved = Join-Path $Folder 'data'
    if (-not (Test-Path -LiteralPath $saved)) { return $true }
    foreach ($f in @(Get-ChildItem -LiteralPath $saved -Recurse -File -Force)) {
        $rel = [IO.Path]::GetRelativePath($saved, $f.FullName)
        if ($rel -match '^(Clips|Recordings)[\\/]') { continue }
        $live = Join-Path $DataDir $rel
        if (-not (Test-Path -LiteralPath $live)) { return $false }
        if ((Get-FileHash -LiteralPath $live).Hash -ne (Get-FileHash -LiteralPath $f.FullName).Hash) { return $false }
    }
    $true
}
function Test-ProgramRestored([string]$Folder, $Changed) {
    $saved = Join-Path $Folder 'program'
    $any = $false
    foreach ($rel in @($Changed)) {
        if (-not $rel) { continue }
        $any = $true
        if (-not (Test-SameFile (Join-Path $AppDir ([string]$rel)) (Join-Path $saved ([string]$rel)))) { return $false }
    }
    $any
}
function Invoke-Undo([string]$Folder) {
    $jf = Join-Path $Folder 'journal.json'
    if (-not (Test-Path -LiteralPath $jf)) { throw "no journal.json in $Folder" }
    $j = Get-Content -LiteralPath $jf -Raw -Encoding utf8 | ConvertFrom-Json
    Say "Going back, from $Folder"
    $aside = Join-Path $Folder ('set-aside-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
    $problems = @()

    Stop-NewProgram
    # Devices first, while the device host copy is still there. A failure must not block the rest.
    try { Undo-Devices $j } catch { $problems += "sound driver: $_" }

    if ($j.backupComplete) {
        $rels = @($j.changedFiles)
        $programBack = Test-ProgramRestored $Folder $rels
        $dataBack = Test-DataRestored $Folder
        $oldLive = [bool](Get-OwnProcess 'Etcher.exe') -and (Get-PortOwner $Port) -eq 'Etcher'
        if ($programBack -and $dataBack -and $oldLive) {
            Say '  Program and saved files already match the backup, and the old Etcher is running. Not closing it.'
        } else {
            if ((Get-Process -Name Etcher -ErrorAction SilentlyContinue) -and (Get-PortOwner $Port) -eq 'Etcher') {
                try { [void](Invoke-Engine '/app/window/quit' Post) } catch {}
                if (-not (Wait-Until { -not (Get-OwnProcess 'Etcher.exe') } 60)) { throw 'close the old Etcher, then run -Undo again' }
            }
            if (-not $programBack) {
                # Program files. matrix\ belongs to VB-Matrix and was never changed.
                $saved = Join-Path $Folder 'program'
                foreach ($rel in $rels) {
                    $live = Join-Path $AppDir $rel
                    $copy = Join-Path $saved $rel
                    if (Test-Path -LiteralPath $copy) { Install-File $copy $live (Join-Path $AppDir '_swap-displaced') }
                    else { Move-Aside $live (Join-Path $AppDir '_swap-displaced') }
                }
            }
        }
        # Saved data: put back the copy; keep what the new version wrote.
        $savedData = Join-Path $Folder 'data'
        if ((Test-Path -LiteralPath $savedData) -and -not $dataBack) {
            foreach ($f in @(Get-ChildItem -LiteralPath $DataDir -Recurse -File -Force)) {
                $rel = [IO.Path]::GetRelativePath($DataDir, $f.FullName)
                if ($rel -match '^(Clips|Recordings)[\\/]') { continue }   # new recordings stay where they are
                $copy = Join-Path $savedData $rel
                if ((Test-Path -LiteralPath $copy) -and (Get-FileHash -LiteralPath $copy).Hash -eq (Get-FileHash -LiteralPath $f.FullName).Hash) { continue }
                $keep = Join-Path $aside "data\$rel"
                [void](New-Item -ItemType Directory -Force (Split-Path $keep))
                Move-Item -LiteralPath $f.FullName -Destination $keep -Force
            }
            Copy-Tree $savedData $DataDir
        }
        if ($j.pluginDir -and (Test-Path -LiteralPath (Join-Path $Folder 'plugin'))) {
            $savedPlugin = Join-Path $Folder 'plugin'
            foreach ($f in Get-ChildItem -LiteralPath $savedPlugin -Recurse -File -Force) {
                $to = Join-Path $j.pluginDir ([IO.Path]::GetRelativePath($savedPlugin, $f.FullName))
                try { Install-File $f.FullName $to (Join-Path $aside 'plugin') } catch { $problems += "plug-in file $($f.Name): $_" }
            }
            Get-Process etcher-deck -ErrorAction SilentlyContinue | Stop-Process -Force   # Stream Deck starts it again
        }
        if ($null -ne $j.runValue) { Set-ItemProperty -LiteralPath $RunKey -Name $RunName -Value $j.runValue }
        else { Remove-ItemProperty -LiteralPath $RunKey -Name $RunName -ErrorAction SilentlyContinue }
        foreach ($l in @($j.shortcuts)) {
            if (-not $l) { continue }
            try {
                $copy = Join-Path $Folder "shortcuts\$($l.file)"
                if (-not (Test-Path -LiteralPath $l.path) -or (Get-FileHash -LiteralPath $l.path).Hash -ne (Get-FileHash -LiteralPath $copy).Hash) {
                    Copy-Item -LiteralPath $copy -Destination $l.path -Force
                }
            } catch { $problems += "shortcut $($l.path): $_" }
        }
        try { Restore-Sound $j $Folder } catch { $problems += "sound choices: $_" }
    }

    if ($j.oldWasRunning -and -not (Get-OwnProcess 'Etcher.exe')) {
        # Minimised, so it does not take the keyboard from the program in front.
        Start-Process -FilePath (Join-Path $AppDir 'Etcher.exe') -WorkingDirectory $AppDir -WindowStyle Minimized
    }
    if ($j.oldWasRunning) {
        if (-not (Wait-Until { Test-Engine } 90)) { $problems += 'the old Etcher did not answer within 90 s' }
        else {
            if ($j.before.routing -and -not (Get-Snapshot).routing) { try { [void](Invoke-Engine '/app/routing/start' Post) } catch { $problems += "routing did not start: $_" } }
            Start-Sleep 3
            $now = Get-Snapshot
            foreach ($k in 'tracks', 'returns', 'steps') {
                if ($now.$k -ne $j.before.$k) { $problems += "$k is $($now.$k), was $($j.before.$k)" }
            }
        }
    }
    if ($problems) { Say 'Went back, with problems:'; $problems | ForEach-Object { Say "  - $_" }; return $false }
    Say 'Everything is back.'
    $true
}

# ---------------------------------------------------------------- apply
function Assert-That([bool]$Ok, [string]$What) { if (-not $Ok) { throw "check failed: $What" }; Say "  ok: $What" }

function Invoke-Apply {
    Say 'Checking before touching anything'
    $build = Get-NewBuild
    Assert-That ([bool]($build.bin['etcher-cli.exe'] -and $build.bin['etcher-ui.exe'])) 'new etcher-cli and etcher-ui are built'
    Assert-That (Test-Matrix) 'VB-Matrix is running'
    Assert-That ([bool](Get-OwnProcess 'Etcher.exe') -and (Get-PortOwner $Port) -eq 'Etcher' -and (Test-Engine)) 'the old Etcher is running and answers'
    Assert-That ((Get-Free $BackupRoot) -gt (Get-Need) -and (Get-Free $AppDir) -gt 200MB) 'enough free disk'
    $driverBefore = Test-Path -LiteralPath $UsbipExe
    if ($Devices) {
        Assert-That ([bool]$IUnderstandUsb) '-IUnderstandUsb given'
        Assert-That (Test-Admin) 'administrator shell'
        Assert-That ([bool]$build.bin['etcher-devhost.exe']) 'device host is built'
        Assert-That ($driverBefore -or ($build.setup -and (Get-FileHash -LiteralPath $build.setup).Hash -eq $SetupSha)) 'driver installer present and genuine'
    }
    $before = Get-Snapshot
    $sounding = @(Get-Sounding 8)
    Assert-That ($AllowSilent -or $sounding.Count -gt 0) 'something is playing (play some music, or use -AllowSilent)'
    $routes = Get-RouteCount
    $broken = @(Get-ChildItem -LiteralPath $DataDir -Filter '*broken-*' -ErrorAction SilentlyContinue).Count

    $folder = Join-Path $BackupRoot (Get-Date -Format 'yyyyMMdd-HHmmss')
    [void](New-Item -ItemType Directory -Force $folder)
    $plugin = Get-Plugin
    $links = @(Get-Shortcut)
    $changed = @('Etcher.exe', $NewLauncher) + @($build.bin.Keys)
    $journal = [ordered]@{
        backupComplete = $false; oldWasRunning = $true; before = $before; routes = $routes
        runValue = Get-RunValue; pluginDir = $(if ($plugin) { $plugin.FullName }); changedFiles = $changed
        defaults = @(Get-DefaultDevice); shortcuts = @(); devices = $null
    }
    Export-Pref $folder
    Copy-Tree $DataDir (Join-Path $folder 'data-before-quit')
    Save-Journal $journal $folder
    Say "Backup folder: $folder"
    Say "To go back by hand:  pwsh -File `"$PSCommandPath`" -Undo `"$folder`""

    $done = $false
    try {
        try { [void](Invoke-Engine '/app/window/quit' Post) } catch { Say "  quit request: $($_.Exception.Message)" }
        Assert-That (Wait-Until { -not (Get-OwnProcess 'Etcher.exe') -and -not (Get-PortOwner $Port) } 90) 'the old Etcher closed'

        foreach ($f in Get-ProgramFileList) {
            $to = Join-Path $folder ('program\' + [IO.Path]::GetRelativePath($AppDir, $f.FullName))
            [void](New-Item -ItemType Directory -Force (Split-Path $to))
            Copy-Item -LiteralPath $f.FullName -Destination $to
        }
        Copy-Tree $DataDir (Join-Path $folder 'data')
        Copy-Tree $DevhostDir (Join-Path $folder 'devhost-data')
        if ($plugin) { Copy-Tree $plugin.FullName (Join-Path $folder 'plugin') }
        [void](New-Item -ItemType Directory -Force (Join-Path $folder 'shortcuts'))
        $i = 0
        $journal.shortcuts = @(foreach ($l in $links) {
            $name = "$((++$i)).lnk"
            Copy-Item -LiteralPath $l -Destination (Join-Path $folder "shortcuts\$name")
            @{ path = $l; file = $name }
        })
        $journal.backupComplete = $true
        Save-Journal $journal $folder
        Assert-That (Test-Path -LiteralPath (Join-Path $folder 'program\Etcher.exe')) 'backup written'

        $aside = Join-Path $AppDir '_swap-displaced'
        foreach ($n in $build.bin.Keys) { Install-File $build.bin[$n] (Join-Path $AppDir $n) $aside }
        Move-Aside (Join-Path $AppDir 'Etcher.exe') $aside

        # Sign-in start: wait for VB-Matrix (starting both together has crashed Etcher), then run hidden.
        $settingsFile = Join-Path $DataDir 'settings.json'
        $settings = if (Test-Path -LiteralPath $settingsFile) { Get-Content -LiteralPath $settingsFile -Raw -Encoding utf8 | ConvertFrom-Json }
        $showWindow = -not (Get-Field $settings 'start_hidden')
        $vbs = @(
            'Set sh = CreateObject("WScript.Shell")'
            'Set wmi = GetObject("winmgmts:\\.\root\cimv2")'
            'dir = sh.ExpandEnvironmentStrings("%LOCALAPPDATA%\Programs\Etcher")'
            'If wmi.ExecQuery("SELECT * FROM Win32_Process WHERE Name=''etcher-cli.exe'' AND CommandLine LIKE ''% serve%''").Count > 0 Then WScript.Quit'
            'For i = 1 To 60'
            '  If wmi.ExecQuery("SELECT * FROM Win32_Process WHERE Name LIKE ''VBAudioMatrix%''").Count > 0 Then Exit For'
            '  WScript.Sleep 2000'
            'Next'
            'WScript.Sleep 25000'
            'sh.Environment("PROCESS")("ETCHER_MIDI") = "1"'
            "sh.Run `"`"`"`" & dir & `"\etcher-cli.exe`"`" serve --ui-port $Port`", 0, False"
            if ($showWindow) { 'WScript.Sleep 3000'; 'sh.Run """" & dir & "\etcher-ui.exe""", 1, False' }
        )
        $launcher = Join-Path $AppDir $NewLauncher
        Move-Aside $launcher $aside
        $vbs | Set-Content -LiteralPath $launcher -Encoding ascii
        if ($null -ne $journal.runValue) { Set-ItemProperty -LiteralPath $RunKey -Name $RunName -Value "wscript.exe `"$launcher`"" }
        $shell = New-Object -ComObject WScript.Shell
        foreach ($l in $links) {
            try { $s = $shell.CreateShortcut($l); $s.TargetPath = Join-Path $AppDir 'etcher-ui.exe'; $s.Arguments = ''; $s.Save() }
            catch { Say "  WARNING: could not repoint $(Split-Path $l -Leaf)" }
        }

        Say 'Starting the new version'
        $env:ETCHER_MIDI = '1'
        Start-Process -FilePath (Join-Path $AppDir 'etcher-cli.exe') -ArgumentList 'serve', '--ui-port', "$Port" -WorkingDirectory $AppDir -WindowStyle Hidden
        Assert-That (Wait-Until { (Test-Engine) -and (Get-PortOwner $Port) -eq 'etcher-cli' } 90) "the new engine answers on port $Port"
        $ui = Start-Process -FilePath (Join-Path $AppDir 'etcher-ui.exe') -ArgumentList '--quiet' -WorkingDirectory $AppDir -PassThru
        Start-Sleep 5
        Assert-That (-not $ui.HasExited) 'the new window stayed open'

        Assert-That (Wait-Until { $n = Get-Snapshot; (-not $before.routing) -or $n.routing } 60) 'routing is on'
        Assert-That (Wait-Until { $n = Get-Snapshot; -not @($before.live | Where-Object { $_ -notin $n.live }) } 60) 'every strip that was live is live'
        $now = Get-Snapshot
        foreach ($k in 'tracks', 'returns', 'chains', 'steps', 'file') { Assert-That ($now.$k -eq $before.$k) "$k unchanged ($($now.$k))" }
        Assert-That ((Get-RouteCount) -eq $routes) "routes unchanged ($routes)"
        Assert-That (@(Get-ChildItem -LiteralPath $DataDir -Filter '*broken-*').Count -eq $broken) 'no saved file was rejected'
        if ($sounding.Count) {
            $after = @(Get-Sounding 30)
            Assert-That ([bool]($sounding | Where-Object { $_ -in $after })) 'sound is moving (keep the music playing)'
        }

        if ($plugin -and $build.plugin -and $build.deckExe) {
            $deckAside = Join-Path $folder 'plugin-displaced'
            foreach ($f in Get-ChildItem -LiteralPath $build.plugin.FullName -Recurse -File -Force) {
                $rel = [IO.Path]::GetRelativePath($build.plugin.FullName, $f.FullName)
                if ($rel -ne 'bin\etcher-deck.exe') { Install-File $f.FullName (Join-Path $plugin.FullName $rel) $deckAside }
            }
            Install-File $build.deckExe (Join-Path $plugin.FullName 'bin\etcher-deck.exe') $deckAside
            Get-Process etcher-deck -ErrorAction SilentlyContinue | Stop-Process -Force
            Say '  Stream Deck plug-in updated. New keys appear after the Stream Deck app is next restarted.'
        }

        if ($Devices) {
            $filters = Get-UsbFilter
            $filters | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $folder 'usb-filters.json') -Encoding utf8
            Invoke-Reg @('export', ($UsbClass -replace '^HKLM:', 'HKLM'), (Join-Path $folder 'usb-class.reg'), '/y')
            Show-UsbRecovery $filters
            $journal.devices = @{ attempted = $true; driverBefore = $driverBefore; filters = $filters
                taskBefore = [bool](Get-ScheduledTask -TaskName $DevTask -ErrorAction SilentlyContinue) }
            Save-Journal $journal $folder
            [void](New-Item -ItemType Directory -Force $SafeDevDir)
            $exe = Join-Path $SafeDevDir 'etcher-devhost.exe'
            Install-File $build.bin['etcher-devhost.exe'] $exe (Join-Path $folder 'devhost-displaced')
            if ($build.setup) { Copy-Item -LiteralPath $build.setup -Destination (Join-Path $SafeDevDir $SetupName) -Force }
            Say 'Installing the sound driver. USB ports restart now.'
            Invoke-DevHost $exe 'install'
            $script:driver = $null
            [void](Wait-Until { try { $script:driver = (Invoke-RestMethod "$DevicesBase/state" -Headers $Headers -TimeoutSec 5).driver } catch {}; $script:driver -in 'ready', 'restart' } 180)
            Assert-That ($script:driver -in 'ready', 'restart') "sound driver installed (state: $($script:driver))"
            if ($script:driver -eq 'restart') { Say '  The driver wants a PC restart before it works.' }
            Assert-That (Wait-Until { $n = Get-Snapshot; $n.routing -and -not @($before.live | Where-Object { $_ -notin $n.live }) } 90) 'sound routing recovered after the USB restart'
        }
        $done = $true
        Say ''
        Say "Done. Backup: $folder"
    } catch {
        Say "FAILED: $($_.Exception.Message)"
    } finally {
        # Also runs on Ctrl+C.
        if (-not $done) {
            try { [void](Invoke-Undo $folder) }
            catch { Say "Going back did not finish: $_"; Say "Run again:  pwsh -File `"$PSCommandPath`" -Undo `"$folder`"" }
        }
    }
    $done
}

# ---------------------------------------------------------------- entry
$modes = @($Plan.IsPresent, $Apply.IsPresent, [bool]$Undo) | Where-Object { $_ }
if (@($modes).Count -gt 1) { throw 'choose one of -Plan, -Apply, -Undo' }
if ($Undo) {
    if (-not (Invoke-Undo (Resolve-Path -LiteralPath $Undo).Path | Select-Object -Last 1)) { exit 1 }
} elseif ($Apply) {
    if ($Devices -and -not $IUnderstandUsb) { throw '-Devices restarts the USB ports; add -IUnderstandUsb to agree' }
    if (-not (Invoke-Apply | Select-Object -Last 1)) { exit 1 }
} else {
    Show-Plan
}
