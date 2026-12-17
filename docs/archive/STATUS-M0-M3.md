# Status archive: M0 to M3, and the live test suite

Moved out of [STATUS.md](../STATUS.md) on 2026-12-17, as written then (finished work; links and section names inside are as they were). Current work is in STATUS.md.

## Done (M0)
- Plan approved: [PLAN.md](../PLAN.md).
- License: dual `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`), set once in the workspace `Cargo.toml`.
- Repo root is `D:\Code\mstsc-linux` (`origin` = `https://github.com/HLalumiere/rustytsc.git`, branch `main`).
- WSL2 Ubuntu 24.04 dev environment: `scripts/setup-wsl.sh` installs Rust 1.100, cmake and all build dependencies. `scripts/cargo.sh` runs cargo with the target dir on the Linux filesystem.
- `crates/rdpfile`: lossless .rdp reader/writer (UTF-16LE/UTF-8/Latin-1, BOM, CRLF/LF, unknown keys, duplicates where the last one wins), a table of known keys, and the typed `RdpConfig` with mstsc defaults.
- `crates/layout`: Wayland outputs to RDP monitor layout (single/multimon/span, selectedmonitors, mixed fractional scales, negative coordinates, scale factors, orientation, limits).
- FreeRDP 3.33.1 is vendored as a git submodule at `vendor/FreeRDP`.
- `crates/freerdp-sys`: build.rs builds FreeRDP as shared libraries with only the client channel set, then bindgen generates bindings. Enabled: FFmpeg (software only: FreeRDP's experimental hwaccel is off, since our GPU pipeline decodes H.264 itself; verbose WinPR asserts stay on in release builds), swscale, Opus, JPEG, Kerberos, AAD, PC/SC, PulseAudio, CUPS, FUSE file clipboard, uriparser, plus the channels urbdrc, rdpecam, rdpewa, rdpgfx, disp, rail, rdpei, cliprdr, rdpsnd, audin, drive, printer, smartcard, serial, parallel, location, video and geometry (`scripts/freerdp-features.sh`).
- `crates/freerdp`: safe wrapper.
  - `Settings`: typed get/set. `apply_rdp_file` feeds our lossless file to FreeRDP's own .rdp parser, `set_layout` builds the monitor array, and `apply_client_defaults` turns on GFX/AVC444, display control and extended mouse.
  - `Session::start(settings, handler)` runs the connection on its own thread. The `Handler` trait gets auth requests, certificate checks, BGRA frames with damage rects, desktop resize, keyboard LEDs and a final `disconnected(reason)`.
  - `SessionHandle` queues `InputEvent`s (scancodes, Unicode, mouse, X buttons, hi-res wheel, focus) from any thread, and `disconnect()` also aborts a connect that's still in progress.
  - FreeRDP's common channel handler wires rdpgfx/video/geometry to GDI.
  - For an IP-literal target, Negotiate skips Kerberos and U2U (`!kerberos,!u2u`), as Windows does. Otherwise every connect waits about 30 s for KDC discovery.
  - Example `crates/freerdp/examples/connect.rs` connects headless, saves the desktop as a PPM (`scripts/ppm2png.py` converts it) and reports the disconnect reason. Credentials come from `RUSTYTSC_USER`/`RUSTYTSC_PASSWORD`, or from a no-echo prompt on the terminal.
- **First real connection (2026-11-29):** a Windows 11 host on the LAN (by IP address), from WSL, using a user-supplied `.rdp` file (kept untracked; root-level `*.rdp` files are git-ignored). TLS with a self-signed certificate (accepted for that session), NLA via NTLM, all channels loaded (GFX, disp, rdpsnd, rdpdr with smartcard and printer, rdpewa), a 2560×1440 desktop captured correctly after 55 frame updates, and a clean local disconnect.
  `bash scripts/cargo.sh run -p freerdp --example connect -- file.rdp --accept-cert --out local/desktop.ppm`
- **Multi-monitor over the wire:** for a `use multimon` file (or `--monitors WxH,...`), the example builds virtual outputs, runs them through `layout::build` and sends the result with `Settings::set_layout`. With the same host and two 2560×1440 monitors (`selectedmonitors:s:0,1`), the server returned a 5120×1440 desktop with a taskbar on each monitor (true multimon, not a stretched span).
- **Mixed resolutions and scales, verified on the same host:** `--monitors 2560x1440,1920x1080@1.25+2560+576` (`WxH[@scale][+X+Y]`, logical coordinates as Wayland reports them) sent monitor 1 bottom-aligned at (2560,360) on a 4480×1440 desktop. Windows drew its taskbar at 60 px against 48 px on monitor 0, so the 125% per-monitor scale was applied.
  - Two bugs found and fixed along the way. `layout` pushed offset monitors to the top/left edge; now start/end/centre alignment is kept, with a randomized no-overlap test. `set_layout` never set `HasMonitorAttributes`, so FreeRDP left out TS_UD_CS_MONITOR_EX and the per-monitor scales never reached the server.
- 51 tests passing (`bash scripts/cargo.sh test --workspace`).

## M1 progress
- `crates/session` (`rustytsc-session` binary): one xdg_toplevel showing the desktop through wl_shm buffers.
  - Presentation: damage-tracked copies into up to 4 shm buffers, paced by frame callbacks. wp_viewporter and wp_fractional_scale keep the desktop 1:1 with physical pixels; a compositor-chosen size (maximized, tiled) scales it for now.
  - Input: evdev keys to RDP scancodes (`keymap.rs`, layout-independent), client-side repeat sent as RDP repeats, Num/Caps Lock sync on focus, held keys released on focus loss, Pause/Ctrl+Break, pointer with X1/X2, vertical and horizontal wheel. Ctrl+Alt+Enter toggles fullscreen.
  - Terminal prompts for credentials and certificates ("always" goes to FreeRDP's known_hosts; not offered with `/public`).
  - mstsc command line: `file.rdp`, `/v: /g: /f /w: /h: /admin /public /prompt /restrictedAdmin /remoteGuard /multimon /span`, plus `--trust-file`.
- **Verified 2026-11-29** against the same Windows 11 host from WSLg: window at 1600×900, NTLM logon, picture, keyboard and mouse all working.
  `bash scripts/cargo.sh run -p rustytsc-session -- file.rdp /w:1600 /h:900`
- Server pointer shapes (`freerdp::PointerUpdate`, `cursor.rs`): decoded by FreeRDP, premultiplied, shown as a cursor surface scaled like the desktop; hidden and default pointers too. Verified live 2026-11-29 (I-beam, resize, hand shapes).
- Text clipboard (`freerdp::ClipboardEvent`, `app/clip.rs`, `cliptext.rs`): Wayland selection to CF_UNICODETEXT and back, CRLF/LF conversion, delayed rendering with a cache, our own selection marked so its echo is ignored. `/allow:clipboard,...` keeps chosen redirections from an untrusted file. Verified live 2026-11-29 in both directions, multi-line.
- Localization: the client sends keyboard layout 0, so the session keeps the remote user's own input languages and the server's culture decides how keys are read (regression test in `settings.rs`). Keys travel as scancodes; the remote layout and IME do the rest, and no local IME is involved. Keys without a scancode that still produce text are sent as Unicode. Verified live 2026-11-29: switching the remote session to French gave AZERTY letters, AltGr+E gave €, and the ^ dead key gave ê.
  - Not handled: Japanese 106/109 and Korean physical keyboards need keyboard type 7/8 at connect; that means detecting the local keyboard model.
  - Fixed during the test: odd-sized server cursors panicked, because shm slots are padded to 64 bytes.
- EGL/GLES presentation (`render.rs`): the desktop is one GLES texture, damaged rects uploaded with glTexSubImage2D, drawn as one quad; libEGL loaded at run time; falls back to shm on any failure (`--renderer=shm` forces it). Verified live 2026-11-29 on WSLg. At startup the client sets `EGL_LOG_LEVEL=fatal` (Mesa's harmless driver-probing warnings) and, on WSL, `GALLIUM_DRIVER=d3d12` (GPU driver, no zink attempt), each only if unset. The log line names the GL driver; on WSLg it is D3D12 on the GPU.
- **M1 is complete.** Next: M2 (per-output fullscreen, multimon/span, dynamic resolution, shortcut inhibit, connection bar). Multi-monitor files fall back to one window until M2.

## M2 progress
- `/l` lists monitors with the IDs `selectedmonitors` uses (`outputs.rs`), verified on WSLg.
- GPU scaling (`render.rs`): the EGL surface is the window's device-pixel size and the desktop texture is drawn scaled into it (bilinear when enlarging, trilinear from mipmaps when shrinking, exact at 1:1), instead of the compositor stretching a desktop-sized buffer (blocky on WSLg). Covers smart sizing and the moment before the server follows a resize. Verified live.
- Multi-monitor fullscreen (`app/multi.rs`, `main.rs::plan`): `use multimon` / `span monitors` / `selectedmonitors` (and `/multimon`, `/span`) build the layout from the real outputs and send it to the server; each output gets a fullscreen window drawing its area through its own GPU renderer (the renderer now takes a source rectangle). Pointer input maps through each window's view. Verified live on WSLg with 2 of 3 monitors (4480x1440). Leaving fullscreen shows one remote monitor in a window (Ctrl+Alt+PgUp/PgDn switches, the title says which); destroying the other windows' EGL surfaces broke the main window's swaps silently (Mesa on WSLg), so its renderer is recreated then. Leaving fullscreen (Ctrl+Alt+Enter or the bar's restore) replaces the window with a new windowed one, which the compositor places as a new window (a window that just left fullscreen kept the fullscreen spot, with its title bar off-screen on WSLg). Span (`/span` or `span monitors`) verified live on the same two monitors: one 4480x1440 remote monitor, each output showing its part; windowed, a span session shows the whole desktop scaled (no monitor switching, since the server sees one monitor). Monitor hotplug: with dynamic resolution on, a multi-monitor session lays itself out again 500 ms after outputs change, sends the new layout over Display Control (capped at the server's monitor limit, primary first) and reopens its windows on the new monitors; a selected monitor that went away falls back to all monitors. Verified live by disconnecting and re-adding a monitor in Windows display settings. Shortcut capture (`app/shortcuts.rs`): `keyboardhook` 0/1/2 (local, remote, remote in fullscreen) through `zwp_keyboard_shortcuts_inhibit_manager_v1` while one of our windows has keyboard focus. WSLg's compositor lacks the protocol (the session says so once and shortcuts stay local), so it still needs a check on bare-metal GNOME/KDE/Sway.
- Dynamic resolution (`freerdp/src/display.rs`, `app/resize.rs`): 300 ms after the window's size or scale settles, the desktop is resized to the window's device-pixel size over Display Control (MS-RDPEDISP, one primary monitor). Requests wait for the server's capabilities. Off with `dynamic resolution:i:0` or `smart sizing:i:1` (smart sizing wins, as in mstsc). Verified live: windowed resize, maximize, fullscreen.
- Window decorations (`app/frame.rs`): server-side where the compositor offers xdg-decoration, otherwise sctk-adwaita's client-side frame (title, minimize/maximize/close, resize edges, window menu, shadow), hidden in fullscreen. Close ends the session. Verified live on WSLg.
- Connection bar (`app/bar.rs`, `ui.rs`): mstsc-style strip at the top of fullscreen sessions showing "user @ server" with pin, statistics, minimize, restore and close buttons; follows `displayconnectionbar` / `pinconnectionbar`. Unpinned it slides up after 1.5 s (0.5 s animation) and slides back down from the top edge; the title area drags it sideways. It is a full-width transparent subsurface whose input region is only the bar (moving a subsurface mid-drag made it oscillate, and unmapping one left a stale image on WSLg). Verified live.
- One EGL context for every window (`render.rs`: `Gpu` holds the context and the desktop texture, uploaded once per change; each window has a `Target`, its EGL surface; the context is made current without a surface for uploads). Verified live with multi-monitor fullscreen, leaving and re-entering it, and monitor switching.
- Statistics overlay (`app/overlay.rs`, `ui.rs`, `freerdp/src/stats.rs`): Ctrl+Alt+F12 shows a Cairo + Pango panel on a desync subsurface with an empty input region, redrawn every second with rates averaged over the last 5 s: renderer, codec (from a wrapper on RDPGFX SurfaceCommand), server updates/s and presented/s, bitrate (freerdp_get_stats) and bytes per update, the server's RTT and bandwidth (autodetect), desktop/window size and scale. Verified live. Next: the connection bar.

## M3 progress
- **Stage B Phase 1, the GPU graphics pipeline, works live:** windowed, dynamic resolution, multi-monitor fullscreen and switching.
  - `crates/freerdp/src/gfx.rs` replaces GDI's rdpgfx callbacks once GDI has set up the channel.
    - PDUs are validated, with caps of 8192 per side, 3×8192² surface pixels and 64M cache pixels.
    - Bitmaps are decoded with FreeRDP's codecs into a per-surface staging buffer laid out like GDI's.
    - Each PDU becomes a `GfxOp`, batched per frame.
  - `crates/session/src/render/compositor.rs` runs the ops on GL: surfaces and cache slots are textures, fills are scissored clears, copies are blits. Mapped surfaces are composited into the shared desktop texture.
  - Video redirection is off on this path.
  - The shm and GDI path is unchanged.
  - CPU with fullscreen AVC444v2 video is 47% of one core (45% before), as expected while FreeRDP still converts H.264 to RGB on the CPU (36% of samples). memcpy fell from about 19% to 15%.
- **Stage B Phase 2: our own H.264 decode and YUV to RGB on the GPU.**
  - `crates/media` binds libavcodec through bindgen and provides `H264Decoder`.
  - The surface's stream(s) go through FreeRDP's own `YUV420CombineToYUV444` into per-surface YUV 4:4:4 planes, with FreeRDP's alignment and LC handling. AVC420 uses the luma combine.
  - Region rects are uploaded as `UploadYuv`, and a shader converts them with FreeRDP's integer formula. For AVC444 it also applies FreeRDP's reverse chroma filter: in each 2×2 block, the top-left chroma becomes 4c minus the other three, when that differs by 30 or more. A test matches FreeRDP's SIMD conversion to within ±1.
  - Fullscreen AVC444v2 video: **17% of one core, down from 47%**. libavcodec decode is now 53% of samples, the combine 4%, memcpy about 18%, the GPU driver about 10%.
  - Next is Phase 3: GPU decode.
- **Stage B Phase 3: GPU decode.**
  - `media::H264Decoder` tries NVDEC through CUDA first, then VA-API, then software. `--decoder=software|cuda|vaapi` picks one. FFmpeg's probing logs are muted.
  - Hardware pictures come back as NV12 with the chroma split, so the combine and shader path is unchanged. A decoder whose hardware fails switches to software and says so.
  - The overlay shows the decode path.
  - On WSLg (RTX 4070 Ti, NVDEC 2% busy), fullscreen AVC444v2 video is **about 12% of one core, down from 17%** (47% before Stage B). What remains is mostly copies: memcpy about 33% of samples, the GPU and CUDA drivers about 26%, the NV12 split 6%, the combine 6.5%. Zero-copy is what would remove them; it needs bare metal ([issue #2](https://github.com/HLalumiere/rustytsc/issues/2)).
- **Stage B Phase 4: frame pacing.**
  - The rdpgfx `OnOpen` callback turns off FreeRDP's automatic acknowledgements. Each `GfxFrame` carries its frame id, and the main thread acknowledges it (`SessionHandle::ack_gfx_frame`, sent from the session thread) once the main window swaps it onto the screen, or after 50 ms if nothing draws (a hidden or minimized window). The server, which waits for acknowledgements, is thereby paced to what is shown.
  - A server that keeps sending is held back: past 32 queued frames the channel thread waits.
  - The overlay shows queue depths.
  - Verified live: "very smooth and responsive, almost like local". CPU is unchanged at about 11.5% of one core on fullscreen video: pacing changes timing, not the work per frame.
- **Hidden cursors on WSLg:**
  - The problem: when a page hides the cursor (YouTube when idle), Windows sends an all-transparent cursor. WSLg draws that as a black square, and it ignores Wayland's "no cursor".
  - The fix: all-transparent cursors count as hidden. On WSL a hidden cursor is a single transparent pixel; elsewhere it is "no cursor". Verified live.
- **Relative mouse mode (m3-04)**, in `app/relmouse.rs`:
  - Ctrl+Alt+M locks the pointer (`zwp_pointer_constraints_v1`, persistent) and sends unaccelerated `zwp_relative_pointer_v1` deltas as `InputEvent::RelMove`. Buttons go as `RelButton`, without a position. The local cursor is hidden while locked.
  - Servers with RDP 10.12+ relative input get relative events. Older ones get absolute moves built from the deltas, without FreeRDP's warning on every event.
  - Ctrl+Alt+M again, or losing keyboard focus, releases the pointer.
  - WSLg offers both protocols and accepts the lock, but never locks (the real cursor is Windows'), so after a second the client says so and gives up. Needs a bare-metal check (GNOME, KDE, Sway).

## M3 findings (2026-11-29)
- **VA-API on WSLg doesn't work:** Ubuntu 24.04's `mesa-va-drivers` (Mesa 25.2.8) has `d3d12_drv_video.so`, but `vaInitialize` fails ("MESA-LOADER: failed to retrieve device information", before libd3d12 is loaded) on both `/dev/dri/card0` and `renderD128`, with the user in the `render` group. Ubuntu also builds Mesa's video drivers without H.264/HEVC (patents). VA-API stays the target for Intel/AMD on bare metal.
- **NVDEC works on WSLg:** WSL exposes `libnvcuvid`, and the system FFmpeg has `h264_nvdec`/CUDA. FreeRDP's FFmpeg decoder uses it with `FREERDP_HWCTX_TYPE=cuda FREERDP_HWCTX_DEVICE=0`, but only when `FreeRDP_SoftwareGdi` is off (it is on by default; with it on FreeRDP skips hardware decode without logging anything).
- **Windows sends Progressive by default:** the host needs the policy "Prioritize H.264/AVC 444 graphics mode for Remote Desktop Connections" for whole-screen AVC444 (the overlay then shows H.264 AVC444v2).
- **Decode isn't the cost:** fullscreen YouTube at 1600x900 with AVC444v2: 48% of one core with software decode, 45% with NVDEC (decoder 2% busy). FreeRDP's hardware path copies each frame back, converts it with swscale, recombines AVC444 and converts to RGB on the CPU, and we copy and upload it again. So FreeRDP's hwaccel isn't worth turning on; the gain has to come from Stage B (AVC444 recombination, YUV to RGB and compositing in shaders).
- **Zero-copy on WSLg is unlikely:** CUDA on WSL has no OpenGL interop, and VA-API doesn't run there, so zero-copy decode needs bare metal. Stage B's GPU conversion can still be built and measured on WSLg with decoded planes uploaded as textures.
- **Profile (perf, release build, same video, 45% of one core):** FreeRDP's CPU YUV444 to RGB conversion (`sse41_YUV444ToRGB_8u_P3AC4R`) 37% of samples, libavcodec decode 27%, libc memcpy about 19%, GPU driver about 5%, AVC444 recombination 2%, all our Rust code 0.5%. Threads: session thread 83%, our main thread 16%. The debug build (48%) wasn't the cause. Order for Stage B: YUV to RGB in a shader first (removes the largest cost), then GPU decode. Because SurfaceToSurface, SurfaceToCache, CacheToSurface and SolidFill read surface pixels, H.264 pixels can only live on the GPU if every GFX operation runs there: one texture per GFX surface, operations as GL draws, other codecs decoded on the CPU and uploaded. `local/profile.sh` records and reports.

## Performance pass (2026-12-02)
- **Profiled with `scripts/profile-session.sh`** (release build, WSLg, RTX 4070 Ti, 1600×900, reliable UDP). Each scenario is timed for 15 s, and perf records user space only. CPU is shown as user + kernel, where 100% is one core:
  - idle: 0.2%;
  - typing: 8.5 to 9.1%;
  - window drag: 10.9 to 12.5%;
  - fullscreen video: 10.2 to 12.3% (7.3 + 5.0). Of that, the window thread takes 5.0% and the decode thread 4.0%;
  - scrolling a web page: 12.9 to 16.1%.

  About 40% of the busy time is in the kernel. Most of that is the GPU, CUDA and dxg drivers (ioctls and their copies), not our code.
- **Fixed: the NV12 chroma split now uses SSE2** (`crates/media`). It went from 0.140 ms to 0.012 ms per 1600×900 picture, 12 times faster, and is checked against the scalar version at odd sizes.
- **Ruled out by measurement:**
  - **Per-frame allocation churn.** A C test of the same pattern, 4.3 MB per frame allocated on one thread and freed on another, costs 7 page faults and about 0.02 ms of kernel time per frame. That is not where the kernel time goes.
  - **Uploading through a persistent mapped pixel buffer** (`GL_EXT_buffer_storage`), filled by the decode thread. Benchmarked on this driver, Mesa D3D12, the window thread's CPU per 1600×900 4:4:4 frame went from 0.40 ms to 0.24 ms. That is about 0.5% of one core at 30 frames per second. Wall time went up, from 0.54 ms to 0.77 ms. It isn't worth a cross-thread ring with fences.
- **The rest of the code isn't hot:** the .rdp parser, clipboard, prompts and live-test runner do not show in the profiles. What remains is copies between the decoder, CPU and GPU. Only zero-copy would remove them, and that needs bare metal ([issue #2](https://github.com/HLalumiere/rustytsc/issues/2)).

## Live test suite
- Built (2026-11-30), see `docs/LIVE-TESTS.md`. First dry run 2026-11-30 11:25 (local time): 4 passed, 1 skipped (E6, no pointer lock on WSLg).
- Groups and test panel (2026-11-30): the 64 cases run in 26 groups, one connection each ([LIVE-TEST-GROUPS.md](../LIVE-TEST-GROUPS.md)); 20 are judged from the log alone; the rest show in a panel inside the session window (Done, then Pass / Fail / Skip / Retry). Live test 2026-11-30 22:11 (local time), the multimon group on WSLg with two monitors: C2 and C5 passed through the panel, including across the window replacement on leaving and re-entering fullscreen; C6 (hotplug) skipped.
- Full live test 2026-11-30 22:57 (local time), WSLg, two monitors, commit 7a2b927: 44 passed, 9 failed, 11 skipped. Found and fixed during the run:
  - the automatic cases waited for FreeRDP's "Logon Info", which `main`'s WLOG_FILTER turned off; they now wait for the session's own sign-in line;
  - C stdout was block-buffered into the pipe, so FreeRDP's INFO lines reached the log only at exit; it's now line-buffered;
  - I2 looked for the drive name " tmp" where FreeRDP registers "_tmp";
  - A8's allow-list missed Remote Guard's refusal errors; it now accepts any ERROR line (refusing is a pass there), and A8 passed live 2026-11-30 23:44.

  Real failures, still open:
  - ~~**E2:** lock keys out of step after toggling them outside the window~~: fixed in 9815993 (resync on every lock change while focused), passed live 2026-11-30 23:04 along with I2;
  - ~~**A2:** no second prompt after a wrong password~~: fixed in c9b3d23 (a rejected sign-in retries with a fresh context and the password cleared, up to three attempts); passed live 2026-11-30 23:41.
  - **B5:** no bar after minimizing from fullscreen and restoring. Cause: the window stays fullscreen and the bar exists, but on WSLg a restored window gets no pointer events until clicked, so hovering the top edge never reveals it. Fixed in 03f448a: the bar slides down for a moment whenever the fullscreen window becomes active again, as in mstsc; B4 then B5 passed live 2026-11-30;
  - ~~**B3:** smart sizing leaves the old window's outline after maximizing~~: the frame's border surfaces, which sctk-adwaita hides on maximize with a null buffer that WSLg keeps on screen. Fixed in 8793f24 (fresh frame surfaces on entering maximized); passed live 2026-11-30 23:24;
  - ~~**audio:** G1 and G6 failed and G5 was skipped in `main`, and G3 grew to a 1 s buffer with underruns and overflows~~: not our code. The 0a2a534 build (before that day's changes) failed the same way, and the device delay grew even with nothing playing: WSLg's PulseAudio sink to Windows had fallen behind. After `wsl --shutdown`, G1 and G3 passed (2026-11-30 23:37). If audio on WSLg turns laggy with a growing device delay, restart WSL first;
  - After the fixes: G6 marked passed by the user (not re-run by the runner), C6 (hotplug) skipped by the user; see docs/live-results/2026-11-30_2346. All of the night's results, with J1 (printers) added: docs/live-results/2026-11-30_combined (65 cases: 54 passed, 0 failed, 11 skipped).
  - `bash tests/live/run.sh` asks for the host, gateway and account once, probes the machine (`rustytsc-session --capabilities`) and asks which monitors to use.
  - It writes 53 cases' `.rdp` files from scratch (`tests/live/cases.toml`), runs each with its log checked automatically, and asks for a verdict.
  - Cases this machine can't run are skipped with the reason.
  - Results are sanitised into `docs/live-results/<date>_<time>`, with no host or account.
- Credentials reach each session through a pipe (`--credentials-fd`), never in argv, the environment or files.
- **Found by the first dry run:** the session binary had no rpath.
  - Under `cargo run` it got the vendored FreeRDP. Run directly (the runner, an install), it loaded the system FreeRDP 3.32, which ignores the connect callbacks we install for 3.33, so pre-connect never ran: no NTLM-only for IP hosts (a 30 s Kerberos stall with a minimal file), no banner quieting, no channel hooks.
  - Fixed with `crates/session/build.rs` (rpath from `DEP_FREERDP3_LIBDIR`), plus a startup check that the loaded FreeRDP matches the build (`freerdp::check_library`).
