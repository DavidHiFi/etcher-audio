# Third-party software

| What | Used for | Licence |
|---|---|---|
| [usbip-audio](https://github.com/network-audio/usbip-audio) 0.1.0, commit 58032ab, © 2026 Stephen von Takach | `src/usb`: the virtual USB sound card and its USB/IP server, changed for Etcher | [MIT](licenses/usbip-audio-MIT.txt) |
| [usbip-win2](https://github.com/vadimgrn/usbip-win2) 0.9.8.1, © 2021-2026 Vadym Hrynchyshyn | The driver and its `usbip.exe`, installed unchanged by `etcher-devhost setup` | [BSD-2-Clause](licenses/usbip-win2-BSD-2-Clause.txt) |

Anything that ships the device host or the driver's installer must ship this file and the `licenses` folder with it.
