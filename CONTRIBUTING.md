# Contributing to Etcher

## Report a bug

[Open an issue](https://github.com/DavidHiFi/etcher-audio/issues/new) with your Windows version, Etcher version, audio device and steps to reproduce the problem. For a plug-in issue, include its name and format. Remove personal paths and recordings before attaching anything.

## Build and test

Fork the project and create a branch from `main`. Install Rust stable for MSVC, Visual Studio C++ Build Tools with the Windows SDK, Node.js, Python 3, PowerShell 7 and Inno Setup 6. Run these commands from a clean checkout in PowerShell.

```powershell
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --locked --release --bins
cargo build --locked --release --manifest-path streamdeck/Cargo.toml
node tests/js-smoke.mjs
node tests/meter-regression.mjs
node tests/sets-regression.mjs
python -B packaging/test_check_release.py
cargo test --locked --release --lib --bin Etcher --test contract
cargo test --locked --release --manifest-path streamdeck/Cargo.toml
python streamdeck/tools/test-tape.py streamdeck/target/release/etcher-deck.exe
./packaging/build.ps1
```

To package again, move the previous `packaging/stage` folder aside first. The installer and Stream Deck package are in `packaging/out`. Run `./packaging/smoke.ps1 -Disposable` only on a disposable Windows PC with a blank user profile. It tests installation, a version upgrade using a local fixture, and removal. It checks that a saved mix survives both operations.

For isolated interface tests use a temporary Windows profile, no audio outputs and `$env:ETCHER_DISABLE_VDEV = '1'`. This blocks management of shared virtual devices for that Etcher process.

## Check a release

The Windows workflow builds and tests before preparing a draft. It compares each download with the tested files and the published scan reports. An alert or incomplete report keeps the draft unpublished. A stable build also requires a final review of that exact draft. To check where a downloaded installer came from, run `gh attestation verify Etcher-Setup-x64.exe -R DavidHiFi/etcher-audio`. This verifies the build record. It does not guarantee safety.

## Send a change

Keep each pull request to one change. Say what you tested and include a screenshot for mixer changes. Use a disposable Windows environment for installer tests.

## Licence

Contributions use the project's [GPL-3.0-or-later licence](LICENSE).
