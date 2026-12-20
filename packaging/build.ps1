param([string]$Version = '1.0.0.0')
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$stage = Join-Path $PSScriptRoot stage
$deck = 'com.davidhifi.etcher.sdPlugin'
$pkg = Join-Path $stage $deck
New-Item -Force -ItemType Directory -Path $stage | Out-Null
foreach ($exe in 'Etcher','etcher-cli','etcher-devices') {
    Copy-Item "$root/target/release/$exe.exe" $stage -Force
}
Copy-Item "$root/LICENSE" $stage -Force
if (Test-Path $pkg) { throw "Build in a fresh staging directory. Already present at $pkg" }
Copy-Item "$root/streamdeck/plugin/$deck" $stage -Recurse -Exclude '*.bak-*','*.log','_old'
New-Item -Force -ItemType Directory -Path "$pkg/bin" | Out-Null
Copy-Item "$root/streamdeck/target/release/etcher-deck.exe" "$pkg/bin" -Force
[IO.Compression.ZipFile]::CreateFromDirectory($pkg,"$stage/Etcher.streamDeckPlugin",[IO.Compression.CompressionLevel]::Optimal,$true)
$runtime = "$stage/MicrosoftEdgeWebview2Setup.exe"
Invoke-WebRequest 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -OutFile $runtime
$signature = Get-AuthenticodeSignature $runtime
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'CN=Microsoft Corporation,') {
    throw 'WebView2 installer signature check failed.'
}
$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (!(Test-Path $iscc)) { $iscc = (Get-Command ISCC.exe).Source }
& $iscc /Qp "/DAppVersion=$Version" "$PSScriptRoot/etcher.iss"
if ($LASTEXITCODE) { throw "Inno Setup failed ($LASTEXITCODE)" }
Copy-Item "$stage/Etcher.streamDeckPlugin" "$PSScriptRoot/out" -Force
