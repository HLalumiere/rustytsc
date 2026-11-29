# Status (2026-11-29)

## Done
- Plan approved: [PLAN.md](PLAN.md).
- Repo root is `D:\Code\mstsc-linux` (`origin` = `https://github.com/HLalumiere/mstsc-linux.git`, branch `main`).
- WSL2 Ubuntu 24.04 dev environment: `scripts/setup-wsl.sh` installs Rust 1.100, cmake and all build dependencies.
- M0 pure-Rust crates, 21 tests passing (`cargo test --workspace` in WSL):
  - `crates/rdpfile`: lossless .rdp reader/writer (UTF-16LE/UTF-8/Latin-1, BOM, CRLF/LF, unknown keys, duplicates where the last one wins), a table of known keys, and the typed `RdpConfig` with mstsc defaults.
  - `crates/layout`: Wayland outputs to RDP monitor layout (single/multimon/span, selectedmonitors, mixed fractional scales, negative coordinates, scale factors, orientation, limits).

## Not done yet
- Signed .rdp verification: the signed scope is parsed, but the PKCS#7 signature isn't checked yet.
- LICENSE isn't chosen yet. Crates are marked `publish = false` until it is.

## Next steps (rest of M0, then M1)
1. Vendor FreeRDP 3.x as a git submodule (pinned tag). `crates/freerdp-sys`: build.rs uses cmake with the channel flags, and bindgen generates bindings for freerdp3/winpr3/freerdp-client3.
2. `crates/freerdp`: safe wrapper (instance lifecycle, settings from `RdpConfig`, callbacks).
3. M1: `mstsc-session` binary with a single xdg_toplevel window, NLA connection, Stage A GDI rendering through EGL, keyboard and mouse.
