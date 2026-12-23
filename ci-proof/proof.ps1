# Every step of the device host's proof, on a machine that is thrown away afterwards.
$ErrorActionPreference = 'Continue'
if (-not $env:GITHUB_ACTIONS) { throw 'Only for a throwaway machine' }
$app = 'C:\Program Files\Etcher'; $out = 'C:\t'
New-Item -ItemType Directory -Force $app, $out | Out-Null
$ProgressPreference = 'SilentlyContinue'
Copy-Item target\release\etcher-devhost.exe, target\release\examples\probe.exe, target\release\etcher-cli.exe, target\release\etcher-ui.exe $app
Copy-Item "$PSScriptRoot\desktop.ps1", "$PSScriptRoot\guest.ps1" $out
$setup = "$app\USBip-0.9.8.1-x64.exe"
Invoke-WebRequest -UseBasicParsing 'https://github.com/vadimgrn/usbip-win2/releases/download/v.0.9.8.1/USBip-0.9.8.1-x64.exe' -OutFile $setup
if ((Get-FileHash $setup).Hash -ne '38cad6d4432b52d5bb9409d9ad03b72fdffc4ada4cd3a48fbeca1a2752a8518a') { throw 'Not the expected driver installer' }
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
function Say($text) { $text | Out-String -Width 260 | Tee-Object -Append "$out\log.txt" }
function Run([string]$file, [string[]]$more) { Say (& powershell -NoProfile -ExecutionPolicy Bypass -File $file @more 2>&1) }
function Guest($step) { Say "=== $step $(Get-Date -Format HH:mm:ss)"; Run "$out\guest.ps1" @($step) }
function Desk($step, $more) {
    Say "=== desk $step $more $(Get-Date -Format HH:mm:ss)"
    Run "$out\desktop.ps1" @(@($step) + @($more | Where-Object { $_ -ne $null }))
    Say (Get-Content -Encoding UTF8 "$out\$step$more.txt" -ErrorAction SilentlyContinue)
}
function Shot($name) {
    Start-Sleep 5
    try {
        $b = [Windows.Forms.SystemInformation]::VirtualScreen
        $i = New-Object Drawing.Bitmap $b.Width, $b.Height
        $g = [Drawing.Graphics]::FromImage($i); $g.CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
        $i.Save("$out\$name.png"); $g.Dispose(); $i.Dispose()
    } catch { Say "no picture ${name}: $_" }
}
try { Set-DisplayResolution -Width 1600 -Height 900 -Force } catch { Say "resolution: $_" }
Set-Service AudioEndpointBuilder -StartupType Automatic; Set-Service Audiosrv -StartupType Automatic
Start-Service AudioEndpointBuilder, Audiosrv
Say (Get-Service AudioEndpointBuilder, Audiosrv | Format-Table -AutoSize)
Say (Get-CimInstance Win32_OperatingSystem | Format-List Caption, Version)
Say "session $((Get-Process -Id $PID).SessionId), sound drivers: $((Get-ChildItem C:\Windows\INF -Filter '*usbaudio*').Name -join ' ')"
Guest setup; Guest create
if ($env:PART -eq 'sound') {
    Desk open-sound 0; Shot created-playback; Desk open-sound 1; Shot created-recording
    Desk defaults; Desk measure; Desk measure-small; Desk engine; Desk loudness; Desk idle; Desk programs
    Desk long
}
if ($env:PART -eq 'window') {
    Guest rename; Desk open-sound 0; Shot renamed-playback; Desk open-sound 1; Shot renamed-recording
    Guest remove-one; Desk open-sound 0; Shot removed-playback
    Guest bring-back
    Guest restart-host
    Desk window open; Shot window-first; Desk window start; Shot window-menu; Desk window add; Shot window-track
    Desk window settings; Shot window-settings; Desk window rest; Desk window small; Shot window-small
    Desk window again; Shot window-again; Desk open-sound 0; Shot window-made-device; Desk window end
}
Guest state; Guest clean
Desk open-sound 0; Shot cleaned
Say "=== finished $(Get-Date -Format HH:mm:ss)"
$bad = @(Select-String -Path "$out\log.txt" -Pattern '^\s*FAIL')
if ($bad) { $bad.Line; exit 1 }
exit 0
