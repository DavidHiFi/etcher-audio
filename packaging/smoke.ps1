# Runs only in a disposable Windows environment. Use an isolated test profile.
param([switch]$Disposable)
$ErrorActionPreference = 'Stop'
if (!$Disposable) { throw 'Use -Disposable on a clean test PC only.' }
$dest = Join-Path ([IO.Path]::GetTempPath()) ('Etcher install test ' + [guid]::NewGuid())
$setup = Join-Path $PSScriptRoot 'out/Etcher-Setup-x64.exe'
$profileDir = Join-Path $env:APPDATA 'Etcher'
if (Test-Path $profileDir) { throw 'An existing Etcher profile is present. Use a blank test user.' }
$files = 'Etcher.exe','etcher-cli.exe','etcher-devices.exe','Etcher.streamDeckPlugin','LICENSE'
$uninstall = Join-Path $dest 'unins000.exe'
function Invoke-SetupTest($Path, $Options) {
    $process = Start-Process -FilePath $Path -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART $Options" -WindowStyle Hidden -Wait -PassThru
    if ($process.ExitCode) { throw "Setup test failed ($($process.ExitCode))" }
}
function Confirm-Install {
    foreach ($name in $files) {
        if ((Get-FileHash "$dest/$name").Hash -ne (Get-FileHash "$PSScriptRoot/stage/$name").Hash) { throw "Invalid $name" }
    }
    & "$dest/etcher-cli.exe" help | Out-Null
    if ($LASTEXITCODE) { throw 'Installed CLI failed' }
}
function Test-Remove {
    Invoke-SetupTest $uninstall ''
    foreach ($name in $files + 'unins000.exe') {
        if (Test-Path "$dest/$name") { throw "Uninstall left $name" }
    }
}
$opts = '/DIR="' + $dest + '"'
Invoke-SetupTest $setup $opts
Confirm-Install
Test-Remove
'Clean install and removal verified'

# Exercise the old AppId and version without executing a flagged nightly download.
$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (!(Test-Path $iscc)) { $iscc = (Get-Command ISCC.exe).Source }
& $iscc /Qp /DAppVersion=0.3.1.6 /Fupgrade-fixture "/O$PSScriptRoot/stage" "$PSScriptRoot/etcher.iss"
if ($LASTEXITCODE) { throw 'Could not build the version upgrade fixture' }
Invoke-SetupTest "$PSScriptRoot/stage/upgrade-fixture.exe" $opts
New-Item -Path $profileDir -ItemType Directory -Force | Out-Null
$set = Join-Path $profileDir 'Saved mix.etcher'
Set-Content -LiteralPath $set -Value '{"name":"Keep my mix"}' -Encoding utf8
$checksum = (Get-FileHash $set).Hash
Set-Content -LiteralPath "$dest/LICENSE" -Value 'Old copy'
Invoke-SetupTest $setup ''
Confirm-Install
if ((Get-FileHash $set).Hash -ne $checksum) { throw 'Upgrade changed the saved mix' }
'Upgrade from an older version fixture verified'
Test-Remove
if ((Get-FileHash $set).Hash -ne $checksum) { throw 'Uninstall changed the saved mix' }
'Uninstall kept the saved mix'
