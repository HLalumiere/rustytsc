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
  - For an IP-literal target, Negotiate skips Kerberos and U2U (`!kerberos,!u2u`), as Windows does. Otherwise every connect waits about 30 s for KDC discovery.
  - Example `crates/freerdp/examples/connect.rs` connects headless, saves the desktop as a PPM (`scripts/ppm2png.py` converts it) and reports the disconnect reason. Credentials come from `MSTSC_USER`/`MSTSC_PASSWORD`, or from a no-echo prompt on the terminal.
- **First real connection (2026-11-29):** a Windows 11 host on the LAN (`192.168.0.104`), from WSL, using a user-supplied `.rdp` file (kept untracked; root-level `*.rdp` files are git-ignored). TLS with a self-signed certificate (accepted for that session), NLA via NTLM, all channels loaded (GFX, disp, rdpsnd, rdpdr with smartcard and printer, rdpewa), a 2560×1440 desktop captured correctly after 55 frame updates, and a clean local disconnect.
  `bash scripts/cargo.sh run -p freerdp --example connect -- file.rdp --accept-cert --out local/desktop.ppm`
- **Multi-monitor over the wire:** for a `use multimon` file (or `--monitors WxH,...`), the example builds virtual outputs, runs them through `layout::build` and sends the result with `Settings::set_layout`. With the same host and two 2560×1440 monitors (`selectedmonitors:s:0,1`), the server returned a 5120×1440 desktop with a taskbar on each monitor (true multimon, not a stretched span).
- **Mixed resolutions and scales, verified on the same host:** `--monitors 2560x1440,1920x1080@1.25+2560+576` (`WxH[@scale][+X+Y]`, logical coordinates as Wayland reports them) sent monitor 1 bottom-aligned at (2560,360) on a 4480×1440 desktop. Windows drew its taskbar at 60 px against 48 px on monitor 0, so the 125% per-monitor scale was applied.
  - Two bugs found and fixed along the way. `layout` pushed offset monitors to the top/left edge; now start/end/centre alignment is kept, with a randomized no-overlap test. `set_layout` never set `HasMonitorAttributes`, so FreeRDP left out TS_UD_CS_MONITOR_EX and the per-monitor scales never reached the server.
- 38 tests passing (`bash scripts/cargo.sh test --workspace`).

## Not verified yet
- Kerberos against a real KDC: from WSL, DNS can't find the `ecsdomain.com` KDC. It needs a host-name target plus krb5.conf or DNS SRV records.
- FreeRDP reported "host key has changed" for this host because `~/.config/freerdp/server/192.168.0.104_3389.pem` already existed. Our callback gets the new-certificate path, not the changed-certificate one. Check how the changed/mismatch flags reach `CertificateInfo` before building the prompt UI.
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
