# The part that needs the test PC's own desktop session: `testpc.ps1 desk "powershell -File C:\t\desktop.ps1 <step>"`.
# Writes to C:\t\<step>.txt.
param([string]$Step, [string]$More)
$ErrorActionPreference = 'Continue'
$probe = 'C:\Program Files\Etcher\probe.exe'
$log = "C:\t\$Step$More.txt"
function Ask($method, $path, $body) {
    $extra = if ($body) { @{ Body = ($body | ConvertTo-Json -Compress); ContentType = 'application/json' } } else { @{} }
    # on its own a list would leave here as one object
    $r = Invoke-RestMethod "http://127.0.0.1:8771$path" -Method $method -Headers @{ 'X-Etcher' = '1' } @extra
    $r
}
function Measure-Run([string[]]$arguments) {
    $threads = [Environment]::ProcessorCount
    $h = Get-Process etcher-devhost; $a = $h.TotalProcessorTime; $t = Get-Date
    & $probe @arguments 2>&1
    $h.Refresh(); $wall = ((Get-Date) - $t).TotalSeconds
    "host used $([math]::Round(($h.TotalProcessorTime - $a).TotalSeconds / $wall * 100, 2))% of one processor ($threads in the test PC) over $([int]$wall) s, memory $([math]::Round($h.PrivateMemorySize64 / 1MB, 1)) MB private, $([math]::Round($h.WorkingSet64 / 1MB, 1)) MB in use"
}
function Mine { Ask GET /programs | Where-Object exe -match 'probe' | Format-Table -AutoSize pid, exe, name, output_device, input_device, @{ n = 'icon'; e = { $_.icon_png_base64.Length } } | Out-String -Width 200 }

& {
    switch ($Step) {
        'open-sound' { Get-Process rundll32, SystemSettings -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Process rundll32.exe "shell32.dll,Control_RunDLL mmsys.cpl,,$More" }
        'open-page' { Get-Process rundll32 -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Process "ms-settings:$More" }
        'defaults' { & $probe defaults }
        'measure' { Measure-Run @('measure', 'desktop', 'stream', '45', '0', '480') }
        'measure-small' { Measure-Run @('measure', 'desktop', 'stream', '45', '-120', '128') }
        'long' { Measure-Run @('measure', 'desktop', 'stream', '620', '80', '480') }
        'engine' {
            # the real engine: a track hears the Desktop device and sends it to the Stream mix return
            @{
                version = 2; master = @{ to = '' }; returns = @(@{ id = 'stream'; name = 'Stream mix'; to = 'device:etcher:stream:to' })
                tracks = @(@{ id = 'desktop'; name = 'Desktop'; from = @{ device = 'etcher:desktop:from' }; to = 'none'; sends = @{ stream = @{ level = 1.0; pre = $true } } })
            } | ConvertTo-Json -Depth 8 | ForEach-Object { [IO.File]::WriteAllText('C:\t\session.json', $_) }
            '{"chains":[],"presets":[]}' | Set-Content -Encoding ascii C:\t\effects.json
            $e = Start-Process 'C:\Program Files\Etcher\etcher-cli.exe' 'run --session C:\t\session.json --routes C:\t\none.json --effects C:\t\effects.json --seconds 75' -PassThru -WindowStyle Hidden -RedirectStandardOutput C:\t\engine-out.txt -RedirectStandardError C:\t\engine-err.txt
            Start-Sleep 5
            Measure-Run @('measure', 'desktop', 'stream', '45', '0', '0')
            $e.Refresh(); "engine used $([math]::Round($e.TotalProcessorTime.TotalSeconds / ((Get-Date) - $e.StartTime).TotalSeconds * 100, 2))% of one processor, $([math]::Round($e.PrivateMemorySize64 / 1MB, 1)) MB"
            $e.WaitForExit(); Get-Content C:\t\engine-out.txt, C:\t\engine-err.txt
        }
        'loudness' {
            $feed = Start-Process $probe 'feed chat 12' -PassThru -WindowStyle Hidden
            Start-Sleep 2
            "a tone of 0.1 recorded from chat each second: $((& $probe record 5 chat) -join ' ')"
            $feed.WaitForExit()
        }
        'idle' { $h = Get-Process etcher-devhost; $a = $h.TotalProcessorTime; Start-Sleep 30; $h.Refresh(); "idle: $([math]::Round(($h.TotalProcessorTime - $a).TotalSeconds / 30 * 100, 2))% of one processor" }
        'programs' {
            $play = Start-Process $probe 'play 45' -PassThru -WindowStyle Hidden
            Start-Sleep 2
            "before:"; Mine
            $exe = (Ask GET /programs | Where-Object exe -match 'probe' | Select-Object -First 1).exe
            "level in desktop, music: $(& $probe meter desktop), $(& $probe meter music)"
            Ask POST /program @{ exe = $exe; direction = 'output'; device_id = 'desktop' } | Out-Null
            Start-Sleep 2
            "output set to desktop (music is what Windows uses anyway):"; Mine
            "level in desktop, music: $(& $probe meter desktop), $(& $probe meter music)"
            Ask POST /program @{ exe = $exe; direction = 'output'; device_id = $null } | Out-Null
            Start-Sleep 2
            "back to default:"; Mine
            "level in desktop, music: $(& $probe meter desktop), $(& $probe meter music)"
            Stop-Process $play -Force

            $feed = Start-Process $probe 'feed chat 40' -PassThru -WindowStyle Hidden
            $record = Start-Process $probe 'record 25' -PassThru -WindowStyle Hidden -RedirectStandardOutput C:\t\record.txt
            Start-Sleep 5
            Ask POST /program @{ exe = $exe; direction = 'input'; device_id = 'chat' } | Out-Null
            "input set to chat:"; Mine
            Start-Sleep 8
            Ask POST /program @{ exe = $exe; direction = 'input'; device_id = $null } | Out-Null
            "back to default:"; Mine
            $record.WaitForExit()
            "level recorded each second (a tone of 0.1 is only in chat): $((Get-Content C:\t\record.txt) -join ' ')"
            Stop-Process $feed -Force
        }
        'window' {
            # the real window on the real engine, pressed through its accessibility names, with no mouse or keyboard
            Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
            Add-Type 'public static class Place { [System.Runtime.InteropServices.DllImport("user32.dll")] public static extern bool MoveWindow(System.IntPtr h, int x, int y, int w, int t, bool p); }'
            $folder = 'C:\Program Files\Etcher'
            function Win { Get-Process etcher-ui -ErrorAction SilentlyContinue | Where-Object MainWindowHandle -ne 0 | Select-Object -First 1 }
            function Place-Window($wide, $high) { [Place]::MoveWindow((Win).MainWindowHandle, 0, 0, $wide, $high, $true) | Out-Null }
            function Open-Window {
                $w = [Diagnostics.Stopwatch]::StartNew(); Start-Process "$folder\etcher-ui.exe" -WorkingDirectory $folder
                while (-not (Win) -and $w.Elapsed.TotalSeconds -lt 30) { Start-Sleep -Milliseconds 20 }
                "window after $([int]$w.ElapsedMilliseconds) ms: '$((Win).MainWindowTitle)'"
            }
            function Press($name) {
                $root = [Windows.Automation.AutomationElement]::FromHandle((Win).MainWindowHandle)
                $named = New-Object Windows.Automation.PropertyCondition ([Windows.Automation.AutomationElement]::NameProperty), $name
                $why = 'not there'
                for ($i = 0; $i -lt 20; $i++) {
                    foreach ($found in $root.FindAll('Descendants', $named)) {
                        $how = $null
                        try {
                            if ($found.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$how)) { $how.Invoke() }
                            elseif ($found.TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern, [ref]$how)) { $how.Toggle() }
                            elseif ($found.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref]$how)) { $how.Select() }
                            else { $why = 'nothing there can be pressed'; continue }
                            Start-Sleep 1; return "pressed $name"
                        } catch { $why = "$_" }
                    }
                    Start-Sleep -Milliseconds 300
                }
                "FAIL: could not press '$name': $why"
                $all = $root.FindAll('Descendants', [Windows.Automation.Condition]::TrueCondition)
                "no '$name' among $($all.Count): $((@($all) | ForEach-Object { $_.Current.Name } | Where-Object { $_ } | Select-Object -First 60) -join ' | ')"
            }
            function See($name) {
                $root = [Windows.Automation.AutomationElement]::FromHandle((Win).MainWindowHandle)
                [bool]$root.FindFirst('Descendants', (New-Object Windows.Automation.PropertyCondition ([Windows.Automation.AutomationElement]::NameProperty), $name))
            }
            function Check($what, $good) { if ($good) { "ok: $what" } else { "FAIL: $what" } }
            function Tracks { @((Invoke-RestMethod http://127.0.0.1:8768/app/session -Headers @{ 'X-Etcher' = '1' }).session.tracks).Count }
            $env:ETCHER_FRAMES = "C:\t\frames-$More.txt"
            switch ($More) {
                'open' {
                    # Nothing is running yet: the window has to start the engine by itself.
                    "engine before the window opened: $(@(Get-Process etcher-cli -ErrorAction SilentlyContinue).Count)"
                    Open-Window
                    $t = [Diagnostics.Stopwatch]::StartNew()
                    while (-not (Get-NetTCPConnection -LocalPort 8768 -State Listen -ErrorAction SilentlyContinue) -and $t.Elapsed.TotalSeconds -lt 20) { Start-Sleep -Milliseconds 250 }
                    "engine started by the window: $(@(Get-Process etcher-cli -ErrorAction SilentlyContinue).Count), answering $([math]::Round($t.Elapsed.TotalSeconds, 1)) s after the window"
                    Start-Sleep 3; Place-Window 1456 850
                }
                'start' { Press 'Start mixing'; Check 'the welcome page is gone' (-not (See 'Start mixing')); Press 'Add a track' }
                'add' {
                    $tracks = Tracks; $had = @((Ask GET /state).devices).Count
                    Press 'Add an audio track'; Start-Sleep 6
                    Check "a track was added ($tracks before, $(Tracks) now)" ((Tracks) -eq $tracks + 1)
                    $state = Ask GET /state
                    Check "it got its own Windows device ($had before, $(@($state.devices).Count) now)" (@($state.devices).Count -eq $had + 1)
                    $state | ConvertTo-Json -Depth 5
                }
                'settings' { Press 'Settings'; Press 'Sound' }
                'rest' {
                    Press 'Close'; Start-Sleep 15
                    $all = Get-Process etcher-ui, etcher-cli, etcher-devhost; $was = @{}; $all | ForEach-Object { $was[$_.Id] = $_.TotalProcessorTime }
                    $ui = Get-Process etcher-ui; $threads = @{}; $ui.Threads | ForEach-Object { $threads[$_.Id] = $_.TotalProcessorTime }
                    $clock = [Diagnostics.Stopwatch]::StartNew(); $last = $ui.TotalProcessorTime
                    $each = 1..20 | ForEach-Object { Start-Sleep -Milliseconds ([math]::Max(0, $_ * 1000 - $clock.ElapsedMilliseconds)); $ui.Refresh(); $now = $ui.TotalProcessorTime; [int]($now - $last).TotalMilliseconds; $last = $now }
                    $used = ($ui.TotalProcessorTime - $was[$ui.Id]).TotalSeconds / $clock.Elapsed.TotalSeconds * 100
                    "processor time in each second, ms: $($each -join ' ')"
                    "busiest threads, ms: $((@($ui.Threads | ForEach-Object { [int]($_.TotalProcessorTime - $(if ($threads[$_.Id]) { $threads[$_.Id] } else { [timespan]0 })).TotalMilliseconds } | Sort-Object -Descending) | Select-Object -First 6) -join ' ')"
                    Check "the window left alone uses under 5% of one processor ($([math]::Round($used, 2))%)" ($used -lt 5)
                    $all | ForEach-Object { $_.Refresh(); "$($_.Name): $([math]::Round(($_.TotalProcessorTime - $was[$_.Id]).TotalSeconds / 20 * 100, 2))% of one processor, $([math]::Round($_.PrivateMemorySize64 / 1MB, 1)) MB" }
                    'how often it drew:'; Get-Content C:\t\frames-open.txt -Tail 12
                }
                'small' { Place-Window 776 559 }
                'again' { $p = Win; $p.CloseMainWindow() | Out-Null; "closed by itself: $($p.WaitForExit(8000)); engine still running: $(@(Get-Process etcher-cli -ErrorAction SilentlyContinue).Count)"; Start-Sleep 1; Open-Window }
                'end' { Get-Process etcher-ui, etcher-cli -ErrorAction SilentlyContinue | Stop-Process -Force; "window and engine ended" }
            }
        }
        default { "No step called '$Step'" }
    }
} *>&1 | Out-String -Width 260 | Set-Content -Encoding UTF8 $log
