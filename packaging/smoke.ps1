$ErrorActionPreference = 'Stop'
$dest = Join-Path ([IO.Path]::GetTempPath()) ('etcher-test-' + [guid]::NewGuid())
function Invoke-SetupTest($Path,$Options) {
    $process = Start-Process -FilePath $Path -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART $Options" -WindowStyle Hidden -Wait -PassThru
    if ($process.ExitCode) { throw "Setup test failed ($($process.ExitCode))" }
}
foreach ($pass in 'Install','Upgrade') {
    Invoke-SetupTest "$PSScriptRoot/out/Etcher-Nightly-Setup-x64.exe" "/DIR=`"$dest`""
    foreach ($name in 'Etcher.exe','etcher-cli.exe','etcher-devices.exe','Etcher.streamDeckPlugin','LICENSE') {
        if ((Get-FileHash "$dest/$name").Hash -ne (Get-FileHash "$PSScriptRoot/stage/$name").Hash) { throw "Invalid $name" }
    }
    & "$dest/etcher-cli.exe" help | Out-Null
    if ($LASTEXITCODE) { throw "Installed CLI failed ($LASTEXITCODE)" }
    "$pass verified"
}
Invoke-SetupTest "$dest/unins000.exe" ''
if (Test-Path "$dest/Etcher.exe") { throw 'Uninstall failed' }
'Uninstall verified'
