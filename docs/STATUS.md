# Status (2026-11-29)

## Done
- Plan approved: [PLAN.md](PLAN.md).
- Repo root is `D:\Code\mstsc-linux` (`origin` = `https://github.com/HLalumiere/mstsc-linux.git`, branch `main`).
- WSL2 Ubuntu 24.04 dev environment: `scripts/setup-wsl.sh` installs Rust 1.100, cmake and all build dependencies.
- M0 pure-Rust crates, 21 tests passing (`cargo test --workspace` in WSL):
  - `crates/rdpfile`: lossless .rdp reader/writer (UTF-16LE/UTF-8/Latin-1, BOM, CRLF/LF, unknown keys, duplicates where the last one wins), a table of known keys, and the typed `RdpConfig` with mstsc defaults.
  - `crates/layout`: Wayland outputs to RDP monitor layout (single/multimon/span, selectedmonitors, mixed fractional scales, negative coordinates, scale factors, orientation, limits).

- FreeRDP 3.33.1 is vendored as a git submodule at `vendor/FreeRDP`.
- `crates/freerdp-sys`: build.rs builds FreeRDP as shared libraries (Ninja, RelWithDebInfo) with only the client channel set, then bindgen generates bindings (FreeRDP/WinPR headers only). 3 smoke tests check the version, the settings round-trip and the built-in channels. Enabled: FFmpeg (with VA-API hwaccel), swscale, Opus, JPEG, Kerberos, AAD, PC/SC, PulseAudio, CUPS, FUSE file clipboard, uriparser, plus the channels urbdrc (USB), rdpecam (camera, V4L2/GStreamer), rdpewa (WebAuthn), rdpgfx, disp, rail, rdpei, cliprdr, rdpsnd, audin, drive, printer, smartcard, serial, parallel, location, video and geometry. `scripts/freerdp-features.sh` prints the full list.
- Total: 24 tests passing.

## Not done yet
- MS-RDPEMSC (mouse cursor channel): FreeRDP only implements the server side, so we'll need our own client DVC plugin later.
- The `system` feature of freerdp-sys (linking against distro FreeRDP through pkg-config) hasn't been tested yet.
- Signed .rdp verification: the signed scope is parsed, but the PKCS#7 signature isn't checked yet.
- LICENSE isn't chosen yet. Crates are marked `publish = false` until it is.

## Next steps (rest of M0, then M1)
1. `crates/freerdp`: safe wrapper (instance lifecycle, settings from `RdpConfig`, callbacks).
2. M1: `mstsc-session` binary with a single xdg_toplevel window, NLA connection, Stage A GDI rendering through EGL, keyboard and mouse.
