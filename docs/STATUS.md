# Status (2026-11-29)

Live dashboard: https://claude.ai/artifact/JcJ2NCDY4DX95hNCzr5acA

## Done (M0)
- Plan approved: [PLAN.md](PLAN.md).
- License: dual `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`), set once in the workspace `Cargo.toml`.
- Repo root is `D:\Code\mstsc-linux` (`origin` = `https://github.com/HLalumiere/mstsc-linux.git`, branch `main`).
- WSL2 Ubuntu 24.04 dev environment: `scripts/setup-wsl.sh` installs Rust 1.100, cmake and all build dependencies. `scripts/cargo.sh` runs cargo with the target dir on the Linux filesystem.
- `crates/rdpfile`: lossless .rdp reader/writer (UTF-16LE/UTF-8/Latin-1, BOM, CRLF/LF, unknown keys, duplicates where the last one wins), a table of known keys, and the typed `RdpConfig` with mstsc defaults.
- `crates/layout`: Wayland outputs to RDP monitor layout (single/multimon/span, selectedmonitors, mixed fractional scales, negative coordinates, scale factors, orientation, limits).
- FreeRDP 3.33.1 is vendored as a git submodule at `vendor/FreeRDP`.
- `crates/freerdp-sys`: build.rs builds FreeRDP as shared libraries with only the client channel set, then bindgen generates bindings. Enabled: FFmpeg (with VA-API hwaccel), swscale, Opus, JPEG, Kerberos, AAD, PC/SC, PulseAudio, CUPS, FUSE file clipboard, uriparser, plus the channels urbdrc, rdpecam, rdpewa, rdpgfx, disp, rail, rdpei, cliprdr, rdpsnd, audin, drive, printer, smartcard, serial, parallel, location, video and geometry (`scripts/freerdp-features.sh`).
- `crates/freerdp`: safe wrapper.
  - `Settings`: typed get/set. `apply_rdp_file` feeds our lossless file to FreeRDP's own .rdp parser, `set_layout` builds the monitor array, and `apply_client_defaults` turns on GFX/AVC444, display control and extended mouse.
  - `Session::start(settings, handler)` runs the connection on its own thread. The `Handler` trait gets auth requests, certificate checks, BGRA frames with damage rects, desktop resize, keyboard LEDs and a final `disconnected(reason)`.
  - `SessionHandle` queues `InputEvent`s (scancodes, Unicode, mouse, X buttons, hi-res wheel, focus) from any thread, and `disconnect()` also aborts a connect that's still in progress.
  - FreeRDP's common channel handler wires rdpgfx/video/geometry to GDI.
  - Example `crates/freerdp/examples/connect.rs` connects headless, saves the desktop as a PPM and reports the disconnect reason. Credentials come from the `MSTSC_USER`/`MSTSC_PASSWORD` environment variables.
- 30 tests passing (`bash scripts/cargo.sh test --workspace`).

## Not verified yet
- **No connection to a real RDP server yet.** RDP is off on this Windows PC (`fDenyTSConnections=1`). To test, either enable Remote Desktop here (then connect from WSL to the host's IP) or use a Hyper-V Windows VM, then run:
  `MSTSC_USER='DOMAIN\user' MSTSC_PASSWORD=... bash scripts/cargo.sh run -p freerdp --example connect -- <host> --accept-cert`
- The `system` feature of freerdp-sys (linking against distro FreeRDP through pkg-config) hasn't been tested.

## Not done yet
- MS-RDPEMSC (mouse cursor channel): FreeRDP only implements the server side, so we'll need our own client DVC plugin.
- Signed .rdp verification: the signed scope is parsed, but the PKCS#7 signature isn't checked yet.
- Pointer (cursor shape) callbacks, gateway messages, smartcard choice and the AAD access-token callback aren't wired into `Handler` yet.
- Crates stay `publish = false`: the short names (`layout`, `freerdp`) are taken or too generic for crates.io, so publishing waits for a naming pass.

## Next steps (M1)
1. `mstsc-session` binary: Wayland connection, a single xdg_toplevel, wl_shm presentation of `Frame`s (EGL comes next), keyboard via xkbcommon to scancodes, mouse.
2. Certificate and credential prompts (terminal first, GTK later).
3. mstsc-style command line (`/v:`, `.rdp` file, `/f`, `/w:`, `/h:`).
