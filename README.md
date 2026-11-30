# rustytsc

A Wayland-native Remote Desktop (RDP) client for Linux. The name is a nod to Windows'
`mstsc.exe`, which it aims to match: true multi-monitor fullscreen, GPU-accelerated
rendering, standard `.rdp` files, and every feature that can work on Linux. It is
written in Rust on top of [FreeRDP 3](https://github.com/FreeRDP/FreeRDP).

## Why

RDP has been around for more than 25 years and is fully documented, yet Linux still
has no open-source client that is feature-complete and as good as mstsc. The existing
clients either lack true multi-monitor fullscreen on Wayland, render on the CPU, or
support only part of the `.rdp` format. As far as I can tell the reason is mostly
ideological ("Microsoft bad"), not technical. For me it is the number one reason I
can't switch to Linux for good: I remote into Windows servers all day, every day. This
project is my attempt to fix that.

## A note on how this is made

**This project is entirely vibe coded with [Claude](https://claude.com/claude-code).**
I'm a C# developer and have never written anything in Rust myself. Claude writes the
code, the tests and the docs. I decide what to build, test every feature live against
real Windows hosts, and report what works and what doesn't. Read the code with that in
mind, and please report bugs, especially security ones.

## Status

Early development. **M0 and M1 are done; M2 is in progress.** You can connect to a
Windows host in a window today, with keyboard, mouse, cursors and text clipboard.
Multi-monitor fullscreen is next.

| Milestone | Scope | Status |
|---|---|---|
| **M0: Foundation** | Cargo workspace, vendored FreeRDP build, `freerdp-sys` bindings, safe `freerdp` wrapper, `.rdp` parser/writer, monitor layout logic | ✅ Done |
| **M1: First pixels** | Wayland window, NLA logon, EGL/GLES rendering (shm fallback), keyboard and mouse, server cursors, text clipboard, certificate and credential prompts, mstsc-style CLI | ✅ Done |
| **M2: mstsc fullscreen** | One fullscreen surface per monitor, `multimon`/`span`/`selectedmonitors`, HiDPI and fractional scaling, hotplug through DISPLAYCONTROL, shortcut capture, connection bar with statistics overlay, `/l` | 🚧 In progress (`/l`, statistics overlay, connection bar, dynamic resolution, multi-monitor and span fullscreen, monitor hotplug and shortcut capture done; HiDPI and shortcut capture still need a bare-metal check) |
| **M3: Acceleration** | VA-API zero-copy H.264 (AVC420/AVC444), GPU compositing, frame pacing, latency tuning, relative mouse | ✅ Done (GPU graphics pipeline, H.264 color conversion and decoding on the GPU: video CPU 47% → 12%; frames paced to the display; relative mouse. Zero-copy, relative mouse and shortcut capture still need a bare-metal check) |
| **M4: Redirection** | PipeWire audio in/out, rich clipboard and file copy, drives, printers, smart cards, USB, cameras, touch and pen | ⏳ Planned |
| **M5: Enterprise** | RD Gateway, Kerberos/KDC proxy, Entra ID (AAD) sign-in, RemoteApp, signed `.rdp` files, libsecret credential storage, auto-reconnect | ⏳ Planned |
| **M6: App and packaging** | GTK4 connection dialog with mstsc's tabs, Save As `.rdp`, Flatpak, deb/rpm, CI | ⏳ Planned |

Details: [docs/PLAN.md](docs/PLAN.md) (design) and [docs/STATUS.md](docs/STATUS.md)
(what is done and verified).

## Features we are working towards

### Display
- **Multi-monitor fullscreen like mstsc:** one fullscreen window per selected monitor, with
  the monitor layout sent to the server so Windows sees real separate screens.
- `use multimon`, `span monitors` and `selectedmonitors`, with `/l` to list monitor IDs.
- Pixel-exact output on HiDPI and fractionally scaled screens (no blurry resampling unless
  smart sizing is on).
- Dynamic resolution: resizing the window, or plugging in and removing monitors, updates
  the remote desktop without reconnecting.
- Standard window borders and title bar in windowed mode (drawn by the compositor where
  it can, otherwise by us, GNOME style).
- Connection bar in fullscreen (user @ server; pin, minimize, restore, close; slides away
  when unpinned and can be dragged sideways), with a statistics
  button that shows a debug overlay: codec, GPU acceleration and decode path, frame rate,
  bitrate, round-trip time, dropped frames, desktop size and monitor layout.

### Rendering
- GPU presentation through EGL/GLES, with a software fallback; smooth GPU scaling for
  smart sizing (bilinear up, trilinear down).
- RDPGFX with H.264 AVC420/AVC444 decoded by VA-API straight to GPU memory, and GPU
  compositing of the server's surfaces.
- Low-latency frame pacing driven by the compositor.

### Input
- Keyboard input that follows the **remote** session's language and layout, as mstsc does.
- Windows shortcuts (Win, Alt+Tab) go to the remote session when the compositor allows
  it; Ctrl+Alt+Home releases them.
- High-resolution and horizontal wheel, extra mouse buttons, relative mouse mode, touch and
  pen (pressure and tilt).

### Connection and security
- NLA/CredSSP (NTLM, Kerberos), TLS, smart card logon, Entra ID (AAD), Restricted Admin and
  Remote Credential Guard.
- RD Gateway (HTTP, WebSocket, RPC), with its own credentials.
- Certificate checks with a trust store, and credentials kept in the system keyring.
- Untrusted `.rdp` files can't turn on redirections silently. You approve them, as with
  mstsc's security warning.

### Redirection
- Clipboard: text today; HTML, RTF, images and files later.
- Audio playback and microphone through PipeWire, with a jitter buffer and clock-drift
  correction. Today audio plays through FreeRDP's PulseAudio backend and crackles
  ([#1](https://github.com/HLalumiere/rustytsc/issues/1)); M4 fixes it.
- Drives, printers (CUPS), smart cards, USB devices, serial ports, cameras and location.

### Files and command line
- Reads and writes standard `.rdp` files (UTF-16 or UTF-8), keeping unknown settings.
- Signed `.rdp` file verification.
- RemoteApp: each remote application gets its own window.
- mstsc-compatible command line: `rustytsc [file.rdp] [/v:host[:port]] [/g:gateway] [/admin] [/f]
  [/w: /h:] [/public] [/span] [/multimon] [/l] [/prompt] [/restrictedAdmin] [/remoteGuard]`.
- Opens `.rdp` files from the file manager.

### Not possible on Linux
- Placing RemoteApp windows at exact screen positions: Wayland compositors decide where
  windows go.
- Capturing system shortcuts on compositors without the shortcuts-inhibit protocol.
- Teams/AV redirection, which is proprietary.

## Trying it

The session binary is `rustytsc-session`. A connection dialog comes later (M6).

```sh
bash scripts/cargo.sh run -p rustytsc-session -- myhost.rdp
bash scripts/cargo.sh run -p rustytsc-session -- /v:myhost /w:1600 /h:900
bash scripts/cargo.sh run -p rustytsc-session -- myhost.rdp /allow:clipboard   # keep chosen redirections from an untrusted file
bash scripts/cargo.sh run -p rustytsc-session -- /l                            # list monitors
```

Credentials and certificate questions are asked in the terminal for now.
Ctrl+Alt+Enter toggles fullscreen; Ctrl+Alt+F12 shows statistics (renderer, codec, update
and present rates, decode path, bitrate, round-trip time), averaged over 5 seconds;
Ctrl+Alt+PgUp/PgDn switches the remote monitor shown in a window; Ctrl+Alt+M locks the
pointer for relative mouse input (games, 3D programs) and releases it again.

## Development

Ubuntu 24.04 (WSL2 or bare metal):

```sh
git submodule update --init --depth 1   # vendor/FreeRDP, pinned to 3.33.1
bash scripts/setup-wsl.sh               # build deps + Rust
bash scripts/cargo.sh test --workspace  # cargo with the target dir on the Linux filesystem
bash scripts/freerdp-features.sh        # show which FreeRDP features/channels were built
bash tests/live/run.sh                  # live test suite against a real host (docs/LIVE-TESTS.md)
```
The first build compiles FreeRDP from `vendor/FreeRDP`, which takes several minutes. To
use the distribution's FreeRDP 3 instead (tested with Ubuntu 24.04's 3.32.2, from
`sudo apt install freerdp3-dev libwinpr3-dev`):

```sh
bash scripts/cargo.sh run -p rustytsc-session --features system -- myhost.rdp
bash scripts/cargo.sh test --workspace --features freerdp-sys/system
```

Distribution builds may leave out optional channels; Ubuntu's has no camera (rdpecam) or
WebAuthn (rdpewa) redirection.

## Dependencies and credits

This project stands on the work of many others. Thank you to everyone who built these.

### Protocol
- [FreeRDP](https://github.com/FreeRDP/FreeRDP) 3.33.1 (Apache-2.0), vendored in
  `vendor/FreeRDP`, including WinPR. It implements the RDP protocol, codecs and channels.

### Rust crates
| Crate | Used for | License |
|---|---|---|
| [smithay-client-toolkit](https://github.com/Smithay/client-toolkit) | Wayland windows, input, outputs, clipboard, event loop (calloop) | MIT |
| [wayland-client](https://github.com/Smithay/wayland-rs), [wayland-backend](https://github.com/Smithay/wayland-rs), [wayland-protocols](https://github.com/Smithay/wayland-rs), [wayland-egl](https://github.com/Smithay/wayland-rs) | Wayland protocol bindings, viewporter, fractional scale, EGL windows | MIT |
| [khronos-egl](https://github.com/timothee-haudebourg/khronos-egl) | EGL bindings | MIT OR Apache-2.0 |
| [glow](https://github.com/grovesNL/glow) | OpenGL ES bindings | MIT OR Apache-2.0 OR Zlib |
| [bindgen](https://github.com/rust-lang/rust-bindgen) | Generating the FreeRDP and FFmpeg bindings | BSD-3-Clause |
| [cmake](https://github.com/rust-lang/cmake-rs), [pkg-config](https://github.com/rust-lang/pkg-config-rs) | Building and finding FreeRDP | MIT OR Apache-2.0 |
| [libc](https://github.com/rust-lang/libc) | System calls (poll, pipes) | MIT OR Apache-2.0 |
| [libloading](https://github.com/nagisa/rust_libloading) | Loading libEGL at run time | ISC |
| [sctk-adwaita](https://github.com/PolyMeilex/sctk-adwaita) | Window title bar and borders where the compositor draws none (GNOME, WSLg) | MIT |
| [cairo-rs](https://github.com/gtk-rs/gtk-rs-core), [pango](https://github.com/gtk-rs/gtk-rs-core), [pangocairo](https://github.com/gtk-rs/gtk-rs-core) | Drawing the connection bar and statistics overlay (text and shapes) | MIT |
| [thiserror](https://github.com/dtolnay/thiserror) | Error types | MIT OR Apache-2.0 |
| [zeroize](https://github.com/RustCrypto/utils) | Wiping passwords from memory | MIT OR Apache-2.0 |
| [serde](https://serde.rs) and [serde_json](https://github.com/serde-rs/json) | Live test catalogue and results | MIT OR Apache-2.0 |
| [toml](https://github.com/toml-rs/toml) | Live test catalogue | MIT OR Apache-2.0 |

These crates pull in further crates of their own; `Cargo.lock` has the complete list.

### System libraries
Linked by FreeRDP or by this client, or installed by `scripts/setup-wsl.sh` for later
milestones:

- **Graphics and display:** Wayland, wayland-protocols, libxkbcommon, Mesa (EGL, GLES), libdrm,
  libva (VA-API)
- **Video and audio:** FFmpeg (libavcodec and libavutil, also used directly by `crates/media` for H.264 decoding; libswscale, libswresample), Opus,
  PipeWire, PulseAudio, ALSA
- **Security:** OpenSSL, MIT Kerberos, pcsc-lite (smart cards), libfido2 and libcbor
- **Devices:** libusb, CUPS, FUSE 3, libv4l
- **Drawing:** Cairo and Pango (connection bar and statistics overlay)
- **UI and storage (M6):** GTK 4, libadwaita, libsecret
- **Other:** uriparser, cJSON, json-c, zlib
- **Testing:** sway and grim, for headless multi-monitor tests

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

FreeRDP (`vendor/FreeRDP`) is a separate project under the Apache License 2.0.
