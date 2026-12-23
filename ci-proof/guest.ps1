# Runs inside the throwaway test PC, never on a PC in use: `testpc.ps1 script guest.ps1 <step>`.
# The device host and probe.exe are in C:\Program Files\Etcher, with the driver's installer beside them.
param([string]$Step)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$app = 'C:\Program Files\Etcher'
$out = 'C:\t'
New-Item -ItemType Directory -Force $out | Out-Null

function Ask($method, $path, $body) {
    $more = if ($body) { @{ Body = ($body | ConvertTo-Json -Compress); ContentType = 'application/json' } } else { @{} }
    try { $r = Invoke-RestMethod "http://127.0.0.1:8771$path" -Method $method -Headers @{ 'X-Etcher' = '1' } -TimeoutSec 20 @more; $r }
    catch [Net.WebException] {
        if (-not $_.Exception.Response) { throw }
        "HTTP $([int]$_.Exception.Response.StatusCode): $($_.ErrorDetails.Message)"
    }
}
function Wait-For([string]$what, [int]$seconds, [scriptblock]$test) {
    $t = Get-Date
    while (((Get-Date) - $t).TotalSeconds -lt $seconds) {
        try { if (& $test) { "$what after $([math]::Round(((Get-Date) - $t).TotalSeconds, 1)) s"; return } } catch { }
        Start-Sleep -Milliseconds 200
    }
    "TIMED OUT: $what"
}
function Wait-Attached { Wait-For 'all devices in Windows' 90 { $d = (Ask GET /state).devices; $d -and -not ($d | Where-Object { -not $_.attached }) } }
function Show-State {
    $s = Ask GET /state
    "driver $($s.driver), setup '$($s.setup)', error '$($s.error)'"
    $s.devices | Format-Table -AutoSize id, name, kind, attached, xruns, margin_ms, running, clock_ppm, error, endpoint_id | Out-String -Width 260
}
function Show-Windows {
    Get-PnpDevice -PresentOnly -Class AudioEndpoint -ErrorAction SilentlyContinue | Sort-Object FriendlyName | Format-Table -AutoSize Status, FriendlyName, InstanceId | Out-String -Width 220
}
function Save-Ids($name) { (Ask GET /state).devices | Sort-Object id | ForEach-Object { "$($_.id) $($_.endpoint_id)" } | Set-Content "$out\$name.txt" }
function Compare-Ids($a, $b) { "same Windows devices ($a, $b): $(-not (Compare-Object (Get-Content "$out\$a.txt") (Get-Content "$out\$b.txt")))"; Get-Content "$out\$b.txt" }

switch ($Step) {
    'setup' {
        foreach ($root in 'HKLM:', 'HKCU:') {
            foreach ($key in 'microphone', 'microphone\NonPackaged') {
                $path = "$root\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\$key"
                New-Item -Path $path -Force | Out-Null
                Set-ItemProperty -Path $path -Name Value -Value Allow
            }
        }
        & "$app\etcher-devhost.exe" autostart on | Out-String
        & "$app\etcher-devhost.exe" start | Out-String
        Wait-For 'host answers' 20 { Ask GET /state }
        'without the header:'; try { Invoke-RestMethod http://127.0.0.1:8771/state -TimeoutSec 5 } catch { "$_" }
        Show-State
        $t = Get-Date
        (Ask POST /setup) | ConvertTo-Json -Compress
        Wait-For 'driver installed' 200 { $s = Ask GET /state; -not $s.setup }
        Show-State
        Get-ChildItem C:\Windows\System32\drivers -Filter 'usbip2*.sys' | ForEach-Object { $s = Get-AuthenticodeSignature $_.FullName; "$($_.Name): $($s.Status), $($s.SignerCertificate.Subject)" }
    }
    'create' {
        Ask POST /device @{ id = 'desktop'; name = 'Desktop'; kind = 'playback' } | Out-Null
        Wait-Attached
        foreach ($d in @('discord', 'Discord', 'playback'), @('music', 'Music', 'playback'), @('stream', 'Stream mix', 'recording'), @('chat', 'Chat mic', 'recording')) {
            Ask POST /device @{ id = $d[0]; name = $d[1]; kind = $d[2] } | Out-Null
        }
        Wait-Attached
        Show-State; Show-Windows
        Save-Ids created
        'refused:'; Ask POST /device @{ id = 'x'; name = ''; kind = 'playback' }; Ask POST /device/remove @{ id = 'nobody' }
    }
    'rename' {
        Ask POST /device @{ id = 'music'; name = 'Vinyl & Tape'; kind = 'playback' } | Out-Null
        Ask POST /device @{ id = 'stream'; name = 'Recording mix'; kind = 'recording' } | Out-Null
        Start-Sleep 2
        Show-State; Show-Windows
        Save-Ids renamed; Compare-Ids created renamed
    }
    'remove-one' {
        Ask POST /device/remove @{ id = 'discord' } | Out-Null
        Ask POST /device/remove @{ id = 'chat' } | Out-Null
        Wait-For 'two devices gone' 20 { @(Get-PnpDevice -PresentOnly -Class AudioEndpoint).Count -eq 3 }
        Show-Windows
    }
    'bring-back' {
        Ask POST /device @{ id = 'discord'; name = 'Discord'; kind = 'playback' } | Out-Null
        Ask POST /device @{ id = 'chat'; name = 'Chat mic'; kind = 'recording' } | Out-Null
        Wait-Attached
        Save-Ids back; Compare-Ids created back
    }
    'restart-host' {
        & "$app\etcher-devhost.exe" stop | Out-String
        Wait-For 'devices gone' 20 { -not (Get-PnpDevice -PresentOnly -Class AudioEndpoint -ErrorAction SilentlyContinue) }
        'it stays stopped:'; Start-Sleep 70; "running: $([bool](Get-Process etcher-devhost -ErrorAction SilentlyContinue))"
        & "$app\etcher-devhost.exe" start | Out-String
        Wait-For 'host answers' 20 { Ask GET /state }
        Wait-Attached
        Save-Ids restarted; Compare-Ids created restarted
        'and after a crash:'
        Stop-Process -Name etcher-devhost -Force
        Wait-For 'devices gone' 20 { -not (Get-PnpDevice -PresentOnly -Class AudioEndpoint -ErrorAction SilentlyContinue) }
        Wait-For 'host started again by itself' 100 { Ask GET /state }
        if (-not (Get-Process etcher-devhost -ErrorAction SilentlyContinue)) { & "$app\etcher-devhost.exe" start; 'started by hand' }
        Wait-Attached
        Save-Ids crashed; Compare-Ids created crashed
    }
    'after-boot' {
        "Windows started $((Get-CimInstance Win32_OperatingSystem).LastBootUpTime), now $(Get-Date)"
        Wait-For 'host answers' 60 { Ask GET /state }
        Wait-Attached
        Show-State; Show-Windows
        Save-Ids booted; Compare-Ids created booted
    }
    'state' { Show-State; Get-Content "$env:LOCALAPPDATA\Etcher\devhost\devhost.log" -Tail 40 }
    'clean' {
        & "$app\etcher-devhost.exe" remove | Out-String
        Wait-For 'driver removed' 60 { (Ask GET /state).driver -eq 'missing' }
        Ask GET /state | ConvertTo-Json -Compress
        & "$app\etcher-devhost.exe" stop | Out-String
        & "$app\etcher-devhost.exe" autostart off | Out-String
        "left: audio devices $(@(Get-PnpDevice -Class AudioEndpoint, MEDIA -ErrorAction SilentlyContinue | Where-Object { $_.FriendlyName -match 'Etcher' -or $_.InstanceId -match 'VID_1209' }).Count), " +
        "usb devices $(@(Get-PnpDevice | Where-Object InstanceId -match 'VID_1209|USBIP').Count), " +
        "driver files $(@(Get-ChildItem C:\Windows\System32\drivers -Filter 'usbip2*').Count), " +
        "driver store $(@(pnputil /enum-drivers | Select-String usbip).Count), program folder $(Test-Path 'C:\Program Files\USBip'), " +
        "tasks $(@(Get-ScheduledTask | Where-Object TaskName -match 'Etcher|USBip').Count), processes $(@(Get-Process | Where-Object Name -match 'etcher|usbip').Count)"
    }
    default { throw "No step called '$Step'" }
}
