# Etcher device host

Gives every Etcher track its own playback device in Windows, and every return its own recording device. The device
carries the track's name, follows a rename, and goes when the track goes.

The host is a small program without a window. It runs on its own, apart from the mixer, so programs keep their
devices while the mixer restarts. It serves one virtual USB sound card per device over loopback, and the signed
[usbip-win2](https://github.com/vadimgrn/usbip-win2) driver plugs them in. Windows uses its own USB sound driver.

```
program -> Windows -> usbaudio2.sys -> usbip-win2 -> device host -> ring -> engine      (playback device)
engine -> ring -> device host -> usbip-win2 -> usbaudio2.sys -> Windows -> program      (recording device)
```

## Using it

| Command | What it does |
|---|---|
| `etcher-devhost run` | Runs the host. Needs administrator rights to plug in and name devices. |
| `etcher-devhost start` | Starts the host through its sign-in task, after a `stop` or an update. |
| `etcher-devhost state` | Prints what `GET /state` returns. |
| `etcher-devhost install` | What the "Set it up" button runs: asks Windows for permission, then turns on `autostart`, starts the host and adds the driver. |
| `etcher-devhost stop` | Stops the host. Its devices leave Windows until `start` or the next sign-in. |
| `etcher-devhost setup` | Installs the driver. `USBip-0.9.8.1-x64.exe` must be beside the program. |
| `etcher-devhost remove` | Makes Windows forget Etcher's devices and removes the driver. |
| `etcher-devhost autostart on` / `off` | Starts the host at sign-in, with administrator rights, and again within a minute if it ever crashes. |

- **Setup restarts every USB 3 hub for a moment.** Keyboards, sound cards and drives on them drop out briefly, so
  setup only runs when it is asked for.
- Install the program in a folder only administrators can write to, such as `C:\Program Files\Etcher`. The sign-in
  task runs it with administrator rights, so anyone who could replace the file would get them too.
- On the PC it is built on, nothing that changes Windows runs without `--allow-live`.
- The device list and `devhost.log` are in `%LOCALAPPDATA%\Etcher\devhost`; `ETCHER_DEVHOST_DIR` moves them.
  `ETCHER_DEVHOST_PORT` changes the port and `ETCHER_USBIP_SETUP` the installer's path.

## HTTP

JSON on `127.0.0.1:8771`. Every request needs the header `X-Etcher: 1`. Requests from web pages are refused.

| Request | Body | Reply |
|---|---|---|
| `GET /state` | | the state, below |
| `POST /device` | `{id, name, kind: "playback" or "recording"}` | the state |
| `POST /device/remove` | `{id}` | the state |
| `GET /programs` | | `[{pid, exe, name, icon_png_base64, output_device, input_device}]` |
| `POST /program` | `{exe, direction: "output" or "input", device_id}` | the programs |
| `POST /setup` | | the state, with `setup: "installing"` |
| `POST /setup/remove` | | the state, with `setup: "removing"` |
| `POST /stop` | | the state |

The state:

```json
{
  "driver": "ready",
  "setup": null,
  "error": null,
  "devices": [{
    "id": "desktop", "name": "Desktop", "kind": "playback", "attached": true,
    "endpoint_id": "{0.0.0.00000000}.{...}", "channels": 2, "rate": 48000,
    "xruns": 0, "underruns": 0, "overruns": 0, "dropped_frames": 0,
    "margin_ms": 2.0, "running": false, "clock_ppm": 0.0,
    "ring": "Local\\EtcherRing-v1-ET...", "error": null
  }]
}
```

- `driver` is `missing`, `restart` (Windows must restart first) or `ready`. Setup and removal take some seconds:
  ask for the state until `setup` is null again, then look at `error`.
- `attached` turns true once programs can use the device, a moment after `POST /device` has answered.
- `endpoint_id` is empty until Windows has the device.
- A program's `device_id` is one of Etcher's ids, or Windows' own endpoint id for any other device. Null puts the
  program back on Windows' default. In the programs list, null means the same.
- Errors have a status other than 200 and the body `{"error": "a sentence for the user"}`: 400 for a bad request,
  403 refused, 404 unknown, 409 not possible right now, 500 when Windows failed.

## The ring

Each device has one ring in shared memory, and [`etcher_devhost::ring`](src/ring.rs) is the client for it:

```rust
use etcher_devhost::ring;

let mut desktop = ring::open_reader("desktop")?;  // what programs play into the device "desktop"
let mut stream = ring::open_writer("stream")?;    // what programs record from the device "stream"

// in the audio callback; interleaved stereo f32 at 48 kHz, any block size
let mut block = [0.0f32; 2 * 480];
let sounding = desktop.read(&mut block);           // silence where there is nothing
stream.write(&block);
```

`read` and `write` never wait, lock, allocate or enter the kernel. Opening fails until the host has made the device,
so try again every
second or so. An open ring stays good when the host restarts, and when its device is removed and made again. One reader and one writer per ring.

**Drift.** The engine's sound card and the virtual ones run on different clocks. Neither side resamples: the host
runs each virtual clock up to 500 ppm faster or slower, so the ring's level stays put and every sample arrives as it
was written. The engine should read and write at a steady rate, from its own sound card's callback.

**Safety margin.** The reader starts once the ring holds its own block, the writer's largest block and the margin.
The margin is 2 ms at first. Each underrun makes it half as big again, at least 2 ms more and up to 100 ms; ten calm
minutes that needed less than half of it take off a twentieth. A level that is higher than needed is lowered only by
leaving out exact silence.

**Counters.** An underrun is counted when a stream ran dry and then went on, not when it ended. An overrun is counted
when the reader stood still for more than 200 ms and jumped forward. `xruns` is the sum of both.

### Layout, for other languages

`Local\EtcherRing-v1-<serial>` in the session of the signed-in user, 131 328 bytes, little endian. The serial is `ET`
and the first 8 bytes, in upper-case hex, of SHA-256 over `playback:<id>` or `recording:<id>`; `/state` gives the
full name.

| Offset | Type | Field |
|---|---|---|
| 0 | u32 × 6 | magic `0x47445445`, version 1, capacity 16384 frames, channels 2, rate 48000, header bytes 256 |
| 64 | u64 | `write`: frames written since the start; the writer's |
| 72 | u32 | `epoch`: goes up when a stream starts |
| 76 | u32 | `streaming`: 1 while the writer has a stream |
| 80 | u32 | `burst`: the largest block written lately, in frames |
| 84 | u32 | `writer_beat`: goes up with every write |
| 88 | u64 | `dropped`: frames that did not fit |
| 96 | u64 | `wrote_at`: time of the last write, performance counter in ns |
| 128 | u64 | `read`: frames read since the start; the reader's |
| 136 | u32 | `margin` in frames |
| 140 | u32 | `primed`: 1 while the reader takes sound out |
| 144 | u32 | `reader_beat` |
| 148 | i32 | `slack`: least frames to spare since the host last looked |
| 152 | u64 | `underruns` |
| 160 | u64 | `skips` |
| 256 | f32 × 2 × 16384 | the frames; frame `n` is at `n % 16384` |

Store the samples, then `write` with release order. Read `write` with acquire order, then the samples.

## Which Windows device is which

Windows knows a USB device by vendor id, product id and serial number. The serial comes from the track's id and kind
alone, so a track is the same Windows device after a restart, a rename, or being removed and made again. Programs
that were set to it find it again.

The USB id is `1209:0001`, which [pid.codes](https://pid.codes/1209/0001/) keeps for private testing. **It must be
replaced before Etcher is given to other people:** pid.codes gives open-source projects a product id of their own
for a pull request. Each device in the list keeps the id it was made with, so the change will not disturb devices
that exist already; put the new one in [`store.rs`](src/store.rs).

Etcher renames devices and turns Windows' sound effects off only on devices whose parent is a USB device with
Etcher's id and an Etcher serial. When Windows makes a brand new device the default, the old choice is put back.

## Checking it

`cargo test -p etcher-devhost` changes nothing in Windows. Everything else runs in a throwaway Windows only:
[`testpc/guest.ps1`](testpc/guest.ps1) goes through setup, creating, renaming, restarting and removal, and
[`testpc/desktop.ps1`](testpc/desktop.ps1) with [`examples/probe.rs`](examples/probe.rs) checks the sound itself.
The probe plays numbered 24-bit samples, so every lost, repeated or changed sample shows.

## Licences

The host is GPL-3.0-or-later, like Etcher. `src/usb` is based on usbip-audio (MIT), and the driver is usbip-win2
(BSD-2-Clause), which is installed as its author released it. See [THIRD-PARTY.md](THIRD-PARTY.md).
