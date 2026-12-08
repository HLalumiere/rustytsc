# Status (2026-12-02)

## Done (M0)
- Plan approved: [PLAN.md](PLAN.md).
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

## Security review (2026-11-30), all findings fixed
1. **Parser differential (high):** FreeRDP's raw `.rdp` parser read keys, types and integers differently from `rdpfile` (leading spaces, `S:`, `0x0`/`0junk`). A crafted file showed `good.example` at authentication level 2 but connected to `evil.example` at level 0 (no certificate check). Now FreeRDP only gets `RdpFile::canonical_text()`, and `rdpfile` parses integers strictly (decimal i32, `i` entries only). There is a regression test with the exact file.
2. **Callback data race (high):** FreeRDP calls `EndPaint`/`DesktopResize` from its dynamic-channel thread and `SetKeyboardIndicators` from the session thread, at the same time. The handler and damage list are now behind mutexes and the disconnect flag is atomic. The `Handler` docs say which thread calls what.
3. **Untrusted `.rdp` files (medium):** `rdpfile::trust::{assess, restrict}` and `FileTrust` in `apply_rdp_file`. An untrusted file only gets the redirections the user allows, every other one is explicitly off, and level 0 becomes 2. The consent UI itself is M6 work. Signatures are still not verified, so signed files are treated as unsigned.
4. **FreeRDP CLI prompts (medium):** gateway consent, smart card choice and logon errors go through new `Handler` methods, with defaults that fail closed. `GetAccessToken` is unset (it's variadic in C, and FreeRDP's versions prompt on stdin), so AAD sign-in fails cleanly until M5.
5. Hex decoding panicked on non-ASCII `b:` values. 6. Passwords weren't wiped: `Credentials` now zeroizes on drop and redacts `Debug`, and temporary C copies are zeroed. 7. Framebuffer vs desktop coordinates: documented on `InputEvent`, plus `Layout::to_framebuffer` / `framebuffer_rect`. 8. Connect hooks now go through `rdpClientContext`, so FreeRDP's common wrappers run. 9. Mixed line endings round-trip exactly. 10. `layout::build` rejects duplicate output ids.
- Live re-test after the fixes, against the same host: the assessment listed Clipboard, Printers, Smart cards and Security keys, all kept off (untrusted). The session connected, 106 frame updates arrived on a 5120×1440 two-monitor desktop, and it disconnected cleanly.
- Checked and fine: certificate decisions fail closed (also on panic), no unwinding into C, abort-during-connect can't use a freed context, no secrets or captures in git history.
- Correction: FreeRDP's "host key has changed" banner on the first connection is printed by its *new*-certificate path (`tls.c`, `match == 1`). Our callback correctly got `VerifyCertificateEx`, with the mismatch flag set.

## Full security audit (2026-12-02)
**Scope:**
- All of our code, with every `unsafe` block and FFI callback.
- What reaches FreeRDP from an `.rdp` file, including FreeRDP's own key list and its Azure (ARM) keys.
- The server-fed paths: graphics pipeline, codecs into staging, H.264 combine, cursors, clipboard text, images and files, audio, drives.
- The certificate and credential flow, signed-file verification, temporary files, and the descriptors the test runner hands down.
- FreeRDP's reliable UDP client (`rdpudp.c`, `rdpemt.c`, `multitransport.c`), the build options, the scripts, and the tracked tree and git history.

**Fixed:**
1. **The credentials prompt didn't say where the password goes (medium).** The host comes from a possibly untrusted file, or from a server redirection, so a password could be typed for an unexpected host. `AuthRequest` now carries `host`: the gateway for gateway sign-in, else the remote computer. The prompt shows it, cleaned (67f3db1).
2. **A password stayed in freed memory (low).** The terminal prompt and the runner's credentials pipe were read through a `BufReader`, whose buffer is freed without being wiped. Both now read into buffers that are wiped (67f3db1).
3. **Inherited descriptors were taken on trust (low).** `RUSTYTSC_CREDENTIALS_FD` and `RUSTYTSC_TEST_FD` were turned into `File`s late, whatever they named. A variable left set in a shell could make the session read and close its own Wayland socket. Now both are claimed first thing in `main`, only if they name an open pipe, and the variables are removed (67f3db1).
4. **Debug audio captures (low).** `RUSTYTSC_DEBUG=audio` wrote the session's sound to predictable names in `/tmp`. The files were world-readable and were written through any link left at the name. Now they are new files only, mode 0600 (ba12e7c).
5. **Clipboard capabilities (hardening).** We stepped from one capability set to the next by a length taken from the wire. That was safe only because cliprdr hands us exactly one set it built itself. Now only that set is read (2dd6f09).
6. **`WITH_EMBEDDED_CLI_IN_RDP_FILES` is now explicitly off (hardening).** This is FreeRDP's default. With it on, `/option` lines in a file would be command-line switches (2dd6f09).
7. **The public repository named the AD domain and the test host's address.** Both are gone from the tree. They remain in git history; rewriting history is the owner's call (2dd6f09).

**Checked and fine:**
- **`.rdp` files:** FreeRDP only ever sees `canonical_text()`. FreeRDP's parser knows no key with a local effect beyond those `trust::restrict` turns off. Its ARM transport talks only to the gateway the summary shows, and needs a token we never supply.
- **Graphics:** every surface id, size, rectangle, cache slot and copy point is checked before a codec writes to staging. Staging is GDI's layout or larger. The GPU side checks each upload's length against its rectangle again. Surfaces, cache and queued frames are bounded (`MAX_PIXELS`, `MAX_CACHE_PIXELS`, `MAX_QUEUED_*`).
- **Clipboard:** DIB, PNG and HTML parsing checks every size and offset. Data is capped at 64 MB, and reads and writes have deadlines and thread caps. Remote files go through FreeRDP's FUSE helper, which rejects `..` names. Local files are served only from the list the user copied.
- **Cursors** are capped at 384×384 and 512 shapes. **Audio** formats are capped (8 channels, 384 kHz) and the jitter buffer caps itself.
- **Certificates and prompts:** both fail closed, also on a panic. No callback unwinds into C. Gateway consent defaults to refuse.
- **Signatures:** the signed text is rebuilt from the same entries we apply, and a secure setting outside the scope makes the file invalid.
- **The UDP tunnel** pins its TLS certificate to the main connection's public key (`emt_verify_peer`). Every header field of a datagram is length-checked before use, and a SYN+ACK must echo our random initial sequence number.
- **Repository:** no credentials, keys or captures in the tree or in history.

**Open (not fixed here):**
- ~~**Untrusted `.rdp` files still connect without asking.**~~ Fixed 2026-12-02: the session asks first (below, "Consent prompt").
- **"Verified" publishers.** A file counts as verified when its certificate chains to a trusted authority under OpenSSL's S/MIME-signing purpose. That only changes the name shown: redirections still need `/allow:`.
- **Server redirection** is followed, as mstsc follows it. The new host's certificate is checked, and the credentials prompt now names that host.
- **Shared folders:** FreeRDP's drive channel follows symlinks inside a shared folder out of it, as Windows follows junctions.
- **UDP, upstream FreeRDP.** Out-of-order chunks are buffered whatever the datagram size: up to 32767 slots of up to 64 KB, about 2 GB, for up to 16 s.
  - Who can trigger it: the server, or someone on the path who spoofs the server's address and guesses our port. The injected data then fails TLS, which ends the tunnel anyway.
  - The fix: dropping datagrams larger than the negotiated MTU would cap it at about 40 MB. Reported to FreeRDP as a private security advisory (2026-12-02); waiting on the maintainers.
- **Rust dependency advisories** (`cargo audit`, 2026-12-02, 176 crates): no vulnerabilities. The yanked `pin-project-lite` 0.2.18 (via glib) was updated to 0.2.19. Two warnings remain, both behind `sctk-adwaita` 0.10, which pins `smithay-client-toolkit` 0.19:
  - `memmap2` 0.8.0 (RUSTSEC-2026-0186, unsound): an unchecked range in `advise_range` and `flush_range`. Its only user, `xkbcommon` 0.7, just maps the keymap and calls neither, so it isn't reachable. It goes away with an `smithay-client-toolkit` 0.20+ upgrade, which needs a newer `sctk-adwaita`.
  - `ttf-parser` 0.25.1 (RUSTSEC-2026-0192, unmaintained): parses only the local font the title bar is drawn with, never server data. No maintained replacement yet.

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
- EGL/GLES presentation (`render.rs`): the desktop is one GLES texture, damaged rects uploaded with glTexSubImage2D, drawn as one quad; libEGL loaded at run time; falls back to shm on any failure (`RUSTYTSC_RENDERER=shm` forces it). Verified live 2026-11-29 on WSLg. At startup the client sets `EGL_LOG_LEVEL=fatal` (Mesa's harmless driver-probing warnings) and, on WSL, `GALLIUM_DRIVER=d3d12` (GPU driver, no zink attempt), each only if unset. The log line names the GL driver; on WSLg it is D3D12 on the GPU.
- **M1 is complete.** Next: M2 (per-output fullscreen, multimon/span, dynamic resolution, shortcut inhibit, connection bar). Multi-monitor files fall back to one window until M2.

## Not verified yet
- Framebuffer origin with monitors left of or above the primary: it follows xfreerdp's convention, but hasn't been checked against a live server.
- Kerberos against a real KDC: from WSL, DNS can't find the domain's KDC. It needs a host-name target plus krb5.conf or DNS SRV records.
- Linking against a distro FreeRDP (`--features system` on rustytsc-session or freerdp, `freerdp-sys/system` workspace-wide) builds, passes all tests and connects live with Ubuntu 24.04's 3.32.2. Before 3.33 the geometry channel is single-instance, so video redirection (geometry + video) is turned off there; video stays in the desktop graphics stream. FreeRDP's certificate banners ("CERTIFICATE NAME MISMATCH", and a misleading "REMOTE HOST IDENTIFICATION HAS CHANGED" for any certificate not yet stored) are cut to fatal-only in both builds, since our prompt shows the real status; WLOG_LEVEL / WLOG_FILTER bring them back. Verified live on both builds. Before 3.33 the connect callbacks go on the instance (cfg `freerdp_3_33`, from `DEP_FREERDP3_VERSION_MINOR`). Ubuntu's build lacks rdpecam and rdpewa.

## Known problems
- Remote audio crackles ([issue #1](https://github.com/HLalumiere/rustytsc/issues/1)). Playback is still FreeRDP's rdpsnd with the PulseAudio backend at 100 ms (on WSLg, a second hop back to Windows). Fix planned for M4: our own rdpsnd device on PipeWire with a jitter buffer and drift correction (`docs/PLAN.md`, "Audio playback").

## Next up (planned 2026-12-02)
In order. Each item ends with its live cases, then README and STATUS.
1. **RemoteApp** (M5): one Wayland window per remote application, with FreeRDP's RAIL channel.
   - The test host needs RemoteApp enabled. On Windows Pro this is a registry setting (`fAllowUnlistedRemotePrograms`).
   - Done: starting the program; one undecorated toplevel per visible remote window, drawn straight from its GFX surface (MapSurfaceToWindow); popups (menus) as subsurfaces of their owner; input mapped through the window's remote offset; moves by the remote title bar done by the compositor (`ALLOWLOCALMOVESIZE`); close; activation.
   - Activation: a click on a window the server doesn't have active sends ClientActivate first (overlapping remote windows otherwise take the click). Keyboard focus leaving is told to the server 100 ms late, and not at all if it reached another of our windows: a deactivate right before an activate leaves the server with no active window.
   - Seen once: the first key after a switch, just after a drag, was lost while Windows showed and removed a full-screen layered popup.
   - Placement: every normal toplevel sits at the largest monitor's top-left corner remotely (local positions don't follow remote ones), so any local resize is a remote resize of the right and bottom edges, with that monitor and the ones lined up right of and below it to grow into. Windows drawn off every monitor show white, so nothing goes there.
   - Resizing: from the remote frame (MoveSize kinds 1-8: Windows' loop ends at once) or our own 6 px edge band (corners reach 20 px, with resize cursors), the compositor resizes (limits enforced on its configures, which WSLg doesn't keep to). Sizes go to the server as it goes, one in flight (or every 200 ms), and the last one when the pointer stops; the picture shows unscaled against the edges not dragged, black around, until the server's answer.
   - Moves: Windows' move loop runs while the compositor moves the window (ending it at once left the Snap Layouts bar), and ends with the button released where it went down; no rectangle is sent (Windows reads one as including the invisible borders, and shrank the window by them each time). Rectangles we do send (placement, resizes) include the borders, learnt per window from the first answer (5, 0, 5, 5 on Windows 11).
   - Maximize and minimize: the local window follows (xdg maximized, minimized, keeping its taskbar entry); focusing a minimized one restores it remotely; leaving maximized waits for the compositor's configure before drawing at the new size (a protocol error otherwise, which ended the connection). A drag on a maximized window restores it outright (Windows only does once the pointer moves in its loop). Minimizing a maximized window keeps it maximized locally (set_minimized only), so restoring brings it back maximized; un-maximizing first left a black window on screen (K5, fixed 2026-12-08).
   - Surfaces: a window that changes size gets a new GFX surface, filled over several frames: it starts as a copy of the window's current picture, and the newest drawn-into one shows. The viewport's size changes only with a picture drawn at it.
   - Desktop size: one remote monitor per local screen (the multi-monitor layout, without a fullscreen window), unless `/w` and `/h` are given. Remote coordinates then start left of or above 0,0.
   - The program starts once per session: the server reports the desktop ready again after the monitor layout, and that started a second copy.
   - Windows 11 Notepad reopens its previous windows on start (its own session restore), which looks like an old session coming back.
   - Mouse input counts from the remote desktop's corner, window orders from the primary monitor's: input points are window points minus the desktop's origin (−640 with a screen left of the primary).
   - Windows 11's Snap Layouts bar (a transparent topmost WS_POPUP, ex 0x80088, across the top 360 px of the primary monitor) appears when a drag starts and, without Explorer in a RemoteApp session, can stay. Remotely it takes clicks on title bars under it (focus seemed stuck); locally it shows black until layered windows get alpha. Server-side workaround: turn off "Show snap layouts when I drag a window to the top of my screen" (`EnableSnapBar` = 0) for the user.
   - Screen-sized layered popups (the Snap Layouts bar while dragging, a desktop-sized layer that flashes) aren't shown until alpha lands.
   - Every remote window shows, including ones the session didn't open (another program's, a window minimized before we connected: it maps blank, to get its taskbar entry). Captionless WS_POPUP windows are toplevels when unowned with WS_EX_APPWINDOW, or when they have a sizing frame and can take focus (no WS_EX_NOACTIVATE or WS_EX_TOOLWINDOW): self-drawn main windows, and dialogs such as the common Save As (owned, untitled, style 0x800C0000), which showed inside its owner until 2026-12-08 (K6).
   - Transparency: ARGB surfaces keep their alpha (Alpha codec decoded and applied on the GPU, fills keep alpha, drawn premultiplied on an EGL surface with alpha). Windows 11 menus (PopupHost) come opaque with a plain rectangle as their shape, their rounded corners and shadow black: in popups, pure black within 32 px of the edges is drawn transparent. Windows paints a menu black for a frame each time it opens (from its cache), so popup frames that are black at five points are skipped; surfaces mapped to windows start black (transparent with alpha), not white. Popups show past their window's right and bottom edges (2026-12-08): WSLg sized a window by xdg's default geometry, the box around it and its subsurfaces, and grew it white to hold a menu sticking out; the toplevel now sets its window geometry to its own surface. What sticks out left of or above the window is still cut, by drawing a smaller surface (a viewport source crop on a subsurface made WSLg drop the connection): Notepad's menus open 5 px left of it, and that part showed as a white strip down the window's edge (seen with the msrdc window recorder: the menu's Windows window 5 px left of Notepad's, which kept its size). A new or moved popup waits for its parent to commit, which is when a subsurface's position applies.
   - Screens (2026-12-07): a new 640x480 screen (an AV receiver) exposed that WSLg sends its screens one by one: the session now waits until they hold still (300 ms, at most 3 s), RemoteApp follows screen changes over Display Control, and an auto-reconnect uses the latest layout (the old one came back after a drop, leaving windows black and stuck at 640x480). The settle wait passed live; following changes and the reconnect layout are not verified live yet.
   - Menus, history: they never showed reliably on WSLg before the fix below (an earlier note took them for working on 2026-12-04). The File-menu hover case (Windows switching back to Edit by itself) was the same stacking bug. A permanent pointer trace is behind `--debug=rail` (enter and leave on every RemoteApp window, motion over popups, with the crop-adjusted remote point and the handler that kept it).
   - **Menus fixed on WSLg (2026-12-07, late).** The xdg_popup plan was dropped: the test program showed WSLg puts xdg_popups under a window whenever it is activated, worse than subsurfaces. A recorder of msrdc's windows (every 15 ms) lined up with `--debug=rail` showed every menu's Windows window is created under Notepad and rises only when msrdc makes it the foreground window. WSLg's source (weston-mirror `libweston/backend-rdp/rdprail.c`) explains why: weston names the active window (the top of its own stacking, the menu) only in its z-order message, sent at the start of a repaint and marked due only when a window is created, destroyed, or draws its first frame; when that message reaches msrdc before it has shown the menu, it is lost and nothing sends it again. Hovering over a hidden menu also raised it (msrdc's doing). Fix (`rail_nudge`, WSLg only): 80 ms after a menu's first frame a 1x1 transparent subsurface goes under its window (synchronized, placed with the window's next commit), and goes 170 ms later, so weston sends the message twice more after the menu shows. Live: every menu that opened hidden rose within 15-30 ms of a nudge. Two related fixes: a menu opening at another size than it was last drawn at (Notepad's Edit menu opens 599 px tall, then shrinks to 536) first showed its old picture at the new size, a light band at its bottom; it now waits for a fresh picture (at most 150 ms). And a click in a menu gives the keyboard to the menu's surface on WSLg, which we took for focus leaving the window and deactivated it on the server, closing its menus (submenus closed when clicked); focus on a menu now counts as its window's, and no activate goes out for a window the server already has active. Live: K2 passes by hand (not yet through the runner). Note: logging with `--debug=rail` (and the recorder) makes menus feel sluggish; judge feel without it. A click in the text area while a menu is open only closes the menu (the menu-bar item stays highlighted, as after Esc): Windows 11 Notepad does the same in a full desktop session (checked by the user), so this matches.
   - Telling them apart: remote main windows get a 2 px outline in the theme blue and a small "user @ host" label right of their title, left of the caption buttons (placed for 100 % remote scaling; hidden on narrow windows). Menus and popups get neither.
   - Closing the last window logs off (2026-12-07): when the last toplevel that was drawn goes and none shows for 2 s, the client starts `logoff.exe` in the session (MS-RDPERP Client Execute), as `conhost.exe --headless logoff.exe` since late 2026-12-07: Windows 11 opened a terminal window for it, which we hid by hiding every window that showed during the logoff, a prompt holding the logoff up included. Now nothing is hidden; a window showing during the logoff ends the 15 s wait below, and closing it again starts the logoff over (the prompt path is not verified live: no way to make a program block a logoff on demand; the headless logoff passed K1 live, no terminal window) and the server ends the connection with ERRINFO_LOGOFF_BY_USER, now a clean end ("The remote session was logged off.", exit 0; also for a sign-out from the desktop, A14). After 15 s without that, it disconnects. Windows the server never draws (an updater's, left in the session) don't count. Before, the session stayed behind and each start added a Notepad to it (four had piled up). Live 22:13: passes (K1).
   - Live cases: the `remoteapp` group (K2 menus, K3 move, K4 resize, K5 maximize/minimize, K6 dialog, K7 menu past its window's edge, K8 focus round trip, K1 logoff last) in one Notepad connection, all judged in the terminal; K9 (a screen at 200 %) on its own. Not yet run through the runner.
   - Scaled screens (2026-12-08, live at 200 % on WSLg, K9): Windows draws the windows at the DPI of the screen they are placed on (the largest), so every RemoteApp window takes that screen's scale: sizes stay in remote pixels and are divided by the scale only towards the compositor (viewport destination, window geometry, min and max sizes, subsurface positions); configures and pointer positions are multiplied back. The outline, the label (drawn at the scale) and the menu key band grow with it. A menu is cut to a whole number of logical pixels at an integer scale. Cursors: WSLg sends Windows the cursor buffer's own size times the screen's scale, ignoring the viewport, and the hotspot unscaled, so on WSLg a RemoteApp cursor at 200 % goes in shrunk by the scale with its hotspot in screen pixels: the right size, a little blocky (WSLg enlarges it after us; the user chose that over crisp at double size). Not handled: a scale change during the session (windows keep their size until they next change it), and windows on a screen of another scale than the largest one's.
   - Fractional Windows scales on WSLg (2026-12-08, 175 %): WSLg passes only whole scales to Linux apps. By default Windows sends it no desktop scale for 175 %, so apps get scale 1 and show at 100 % size (sharp, too small). In `%USERPROFILE%\.wslgconfig`, section `[system-distro-env]` (keys become weston's environment; other sections are ignored; restart with `wsl --shutdown`): `WESTON_RDP_FRACTIONAL_HI_DPI_SCALING=true` keeps scale 1 and Windows stretches by 1.75 (right size, blurry); `WESTON_RDP_FRACTIONAL_HI_DPI_SCALING_ROUNDUP=true`, read only with fractional off, makes it scale 2 with no shrinking (sharp, about 14 % big). Not ours to fix; the user keeps roundup. On a bare-metal desktop the compositor would report 1.75 and our scale follows it.
   - Menu border (2026-12-08): Windows 11 sends a menu's shadow as black; it is drawn transparent, with a thin dark grey border (one logical pixel, 80 %) where it touches the menu, following its rounded corners. (A soft synthesized shadow was tried and dropped.) The border check samples only inside the window: past its right and bottom edges the surface holds leftovers, which samples between pixels blended in, a second border line there.
   - Left: alpha for layered popups (screen-sized ones such as the Snap Layouts bar show black).
2. **The rest of M4**, depending on the hardware at hand:
   - ~~cameras (rdpecam)~~ done 2026-12-08; USB devices (urbdrc; on WSL through usbipd): translated, live test L3 pending;
   - smart cards (PC/SC), serial ports, location;
   - touch and pen (rdpei; needs a touch screen, so bare metal).
3. **MS-RDPEMSC** (the mouse cursor channel): our own client DVC plugin, since FreeRDP only has the server side.
4. **The rest of M5**, needing infrastructure we don't have here:
   - an RD Gateway (HTTP, WebSocket, RPC; `/g:` exists but is untested; also checks that UDP stays off through it);
   - a KDC proxy;
   - Entra ID sign-in (needs an Entra-joined host; the token callback needs a C shim, since it's variadic).
5. **M6:** CI first (build, unit tests, clippy and `cargo audit` on every push), then the GTK4 connection dialog (mstsc's tabs, Save As, the consent prompt as a dialog), then Flatpak, deb and rpm.

Dropped (2026-12-08): files by drag and drop. mstsc has none (Remote Desktop has no drag and drop channel; Microsoft points to drive redirection or copy and paste, which we have), and WSLg passes no drags from Windows apps to Linux ones, so it couldn't be tested here either.

Set aside: B4's one-off drop after leaving fullscreen (2026-12-02 22:36, UDP tunnel up; the server closed the connection after rdpgfx got a PDU of length 0). It hasn't come back in later runs, so it's treated as resolved until it shows up again. If it does: rerun B4 with `--log-filter=com.freerdp.core.multitransport:DEBUG`, then with `--tcp-only`; if it's the tunnel, it's an upstream FreeRDP report.

Needs a bare-metal Linux desktop: zero-copy H.264 ([#2](https://github.com/HLalumiere/rustytsc/issues/2)), relative mouse, fractional scaling, and Wi-Fi for UDP.

## Not done yet
- ~~Credentials in the system keyring~~: done 2026-12-04 (`keyring.rs`, M5), as mstsc's "Remember me". libsecret is loaded at run time (no build dependency; no keyring, no offer). One entry per kind (remote computer or gateway) and host, lower case without the port, in schema `io.github.rustytsc.Credentials` with attributes kind, host and user, the password as the secret. Order on a sign-in request: the runner's pipe, then the keyring (once per host and only for the request's account if it names one; a second request for the same host means it was rejected, so it asks), then the prompt, which then asks "Remember these credentials?" (default no). What was typed is saved only on `connected`, on a thread since the keyring may ask to be unlocked, replacing that host's entry. `/public` neither reads nor saves, `/prompt` asks anyway but still offers to save, and `--forget` removes the entries for the computer and its gateway. Live A25 to A28 (needs gnome-keyring on WSLg) pass 2026-12-04 18:24 and 18:25. Fixed 2026-12-07: after a keyring restart (on WSL, whenever Linux restarts) the keyring is locked, and a locked GNOME Keyring entry shows only hashed attributes and a placeholder `xdg:schema`, so libsecret's search (which names the schema) found nothing, never asked to unlock, and the saved credentials went unused; the user was asked for them every time. Now a search by kind and host alone unlocks first (SECRET_SCHEMA_DONT_MATCH_NAME), then the usual one reads the accounts; save and `--forget` unlock first too. Live: the unlock prompt shows, then it signs in with the saved credentials (A29). On WSL, Linux stops 15 s after its last process (`instanceIdleTimeout` in `.wslconfig`, `[general]`; -1 keeps it running), which locks the keyring again. A manual case can't take a typed password: the runner waits for Enter on the same terminal, so A27 is automatic, from a `keyring: not used (/public)` line.
- MS-RDPEMSC (mouse cursor channel): FreeRDP only implements the server side, so we'll need our own client DVC plugin.
- ~~Signed .rdp verification~~: done 2026-12-01 (`rdpfile::sign`, M5). The signed text is rebuilt from the scoped settings as rdpsign signs it (scope order, CRLF, the signscope line, a NUL, UTF-16LE), and the detached PKCS#7 signature inside rdpsign's 12-byte header is checked with the system OpenSSL; trusted means the signer chains to the system CA store. A secure setting outside the scope, or repeated more often than the scope names it, makes the file invalid, since the last occurrence of a key wins. Invalid files are refused unless `--trust-file`. Live tests H6 (signed) and H7 (tampered) sign with a throwaway certificate per run, and both passed live 2026-12-01 00:13. Checked against Windows' own rdpsign.exe too: it ends lines with CR CR LF (now read as a line ending, while any other CR still disqualifies a line), breaks the base64 with spaces, and orders the scope its own way; its file verifies, a changed signed setting fails, a changed unsigned one doesn't. That file is kept as a test fixture (crates/rdpfile/tests/data/rdpsign-exe.rdp; its throwaway certificate's key was deleted).
- Reliable UDP transport ([issue #4](https://github.com/HLalumiere/rustytsc/issues/4), closed 2026-12-02; Wi-Fi, lossy links and the gateway path weren't tried live): the build turns on FreeRDP's `WITH_RDPEUDP` (MS-RDPEUDP, RDPEUDP2, RDPEMT; experimental upstream). When the server asks for a reliable tunnel, FreeRDP sets it up and moves the dynamic channels to it with Soft-Sync. It declines through a gateway or proxy, and for lossy UDP, which it doesn't implement. `--tcp-only` declines it. The overlay's Transport line shows TCP, set-up, or TCP + reliable UDP, and the log says `transport: reliable UDP tunnel ready` (live test H5; H8 checks `--tcp-only`). If a ready tunnel breaks, FreeRDP ends the connection: channels can't move back to TCP, so auto-reconnect brings the session back (below).
  - Live 2026-12-02: H5 and H8 pass; the tunnel is ready 17 ms after the request (RDP-UDP 0x0101, MTU 1232), before sign-in completes.
  - TCP vs UDP on the same desktop (`scripts/compare-transport.sh`, release build, 1600×900, YouTube, window drags): on this fast LAN they feel the same. Both present about 30 frames/s of AVC444v2 on NVDEC. With UDP the server also measures the round trip (4 ms); over TCP it reports none. Audio drifted out of sync in both, because the WSLg sink's device delay grew (UDP 0.4 to 1.3 s, TCP 0.4 to 0.9 s), the known WSLg problem (`wsl --shutdown`), not the transport. UDP stays on by default, as in mstsc.
  - The comparison showed two overlay gaps, both fixed: the bitrate only counted the TCP connection, which carries almost nothing once graphics move to UDP (it now shows the encoded graphics bitrate and the TCP figure); and "updates from the server" counted only FreeRDP paint batches, which the GPU pipeline never makes, so it read 0 over TCP too (GPU-pipeline frames now count).
- Auto-reconnect (2026-12-02), as mstsc: on by default; `autoreconnection enabled:i:0` turns it off and `autoreconnect max retries` (default 20) bounds it. FreeRDP's `client_auto_reconnect` reconnects only after a network break (no ERRINFO), with the server's auto-reconnect cookie, so no new sign-in.
  - Our `RetryDialog` runs before each attempt: the first goes at once, then one every 3 s. It logs `reconnecting: attempt n of m`, and the session shows a centred notice (`app/notice.rs`). A local disconnect stops it: `SessionHandle::disconnect` sets a stop flag that the wait checks, and the abort event interrupts an attempt in flight.
  - On success (`reconnected` in the log) the session drops what was queued for the old connection (input, frame acknowledgements, clipboard replies) and keeps the latest desktop size and layout. The window and GDI stay; the graphics channel reopens and the server resets it. The screen keeps the last picture until the new connection has drawn about the whole desktop (90% of its area, at most 2 s): the server deletes and recreates every surface, which showed black for a second in the first live run, and releasing on its first small fill still flashed in the second.
  - The held picture (2026-12-02) also covers a graphics reset: switching between windowed and fullscreen resizes the remote desktop, and the server resets the pipeline and recreates every surface, which showed black (seen in B4). Up to 2 s, until about 90% of the desktop is drawn again, as after a reconnect. `--debug=frames` logs the next 40 frames after a reset or reconnect, each operation with its colour; B4 and A15 run with it.
  - What it showed (2026-12-02): after every reset the server's first frame is a one-colour update of the whole desktop, black (Y 0, U 128, V 128); just after a reconnect it was red (Y 52, U 99, V 254), and the server then deleted the surface, recreated it and drew the real picture. The hold counted that placeholder as "the whole desktop drawn" and let it show: the red frames on reconnecting. A one-colour update of half the desktop or more no longer counts toward releasing the hold. Live 23:11: the red frames on reconnecting and the black flash on switching are gone (A15, B4 pass). The red placeholder also came at first logon, before anything was held, so the hold now also covers the first picture (nothing shows until the desktop is drawn, 2 s at most). Live 23:13: A15 passes with the red placeholder held back at logon and on reconnecting.
  - Sound after a reconnect (live test A24, 2026-12-02): the sound channel comes back, and the server renegotiates formats and opens a new stream, which plays. But Windows recreates the session's audio device, and a browser that was playing keeps the old one, which is gone: it stays silent until the page is reloaded (stopping and playing again isn't enough). That happens on the server, so the client can't fix it. The clipboard and the shared home folder come back too.
  - When the UDP tunnel broke the connection, FreeRDP waits a moment before reconnecting, since Windows drops a reconnect that arrives during its teardown.
  - Live tests A15 (TCP cut, you check the notice), A16 (UDP tunnel cut) and A17 (turned off): the session cuts its own socket with `RUSTYTSC_TEST_DROP`, honoured only under the runner. For UDP it re-points the tunnel's socket at a black hole (192.0.2.1): shutting a UDP socket down only makes reads return nothing, which the tunnel never noticed.
  - Live 2026-12-02 21:25: A15 passed (the session came back with Notepad intact; attempt 1 was refused while Windows tore the old connection down, attempt 2 three seconds later got in), except a black second after reconnecting, since fixed. A17 behaved right. Both failed only on the transport's expected ERROR lines, now allowed. A16's first version of the cut did nothing (above). Second run (21:35): A15 and A16 passed (A15 with a small flash on reconnecting, now addressed); A17 failed only on FreeRDP's backtrace lines after the transport error, now allowed. Third run (21:44): A15 and A17 passed, so all three now pass live.
- The AAD access-token callback isn't wired into `Handler` yet. It needs a small C shim, because the callback is variadic.
- ~~Consent prompt for untrusted `.rdp` files~~: done 2026-12-02 on the terminal (`consent.rs`), until M6's dialog. Before anything connects or opens, a file not opened with `--trust-file` shows its summary (computer, gateway, KDC proxy, publisher, what it asks for). Its redirections stay off; the user can allow some by number (`/allow:` answers that question), then must answer y to connect. No terminal, no answer or anything but y: it doesn't connect. `--connect-untrusted` skips the question (scripts, and the live runner for every case but A18 and A19, which test the prompt). Passed live 2026-12-02 21:51 and 21:52: A18 (no: it doesn't connect, exit 2), A19 (clipboard only, then yes), and A8 and A9 unchanged.
  - The system-FreeRDP build (H4) had stopped compiling: FreeRDP 3.32 has no `freerdp/multitransport.h`, used since the UDP work. Fixed: the header is included only when present, and the tunnel state and `--tcp-only` (`Settings::decline_udp`) are gated on `freerdp_3_33`; before 3.33 there is no UDP client, so it reports TCP. H4 passed live 2026-12-02 22:02.
- Command line standardized (2026-12-02, `cli.rs`): mstsc's switches keep mstsc's style (`/v:host`, any case, `-` too), and ours are GNU long options (`--name`, `--name=value` or `--name value`). An absolute path such as `/home/me/a.rdp` is the file, not a switch, and so is everything after `--`. Old spellings are refused with a hint (`/allow:` asks "did you mean --allow?").
  - The environment variables became switches: `--renderer`, `--decoder`, `--audio-backend`, `--debug`, and for the runner `--credentials-fd`, `--test-fd` and `--test-drop`. A variable left set in a shell no longer changes a session. `--log-level` and `--log-filter` set FreeRDP's `WLOG_LEVEL`/`WLOG_FILTER` (which still work).
  - New: `--set=KEY:TYPE:VALUE` (any `.rdp` setting, applied after the file's trust restriction since the user typed it), `--check`, `--user`, `--domain`, `--cert-fingerprint` (FreeRDP's accepted-fingerprint list; with it, a certificate that would need a question is refused), `--title`, `--stats`, `--log-file`, `--version`, and `--fullscreen` (`/fullscreen` and `/help` weren't mstsc's).
  - mstsc's `/shadow`, `/control` and `/noConsentPrompt` aren't possible: mstsc gets a shadow invitation from the server over RPC (MS-TSTS `RpcShadow2`), and FreeRDP has no client for it. They're refused with that reason.
  - Live tests A20 (`--check`), A21 (`--set`), A22 (`--version`) and A23 (`--title`, `--stats`). `--cert-fingerprint` and `--log-file` are unit-tested and tried by hand only. A certificate already in FreeRDP's known_hosts is accepted before the pin is consulted, so a live mismatch test would need a host the runner hasn't stored.
- Crates stay `publish = false`: the short names (`layout`, `freerdp`) are taken or too generic for crates.io, so publishing waits for a naming pass.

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

## Next steps (M2)
1. M2: one fullscreen surface per selected output, multimon/span/selectedmonitors from the file.
2. Dynamic resolution: resize the remote desktop to the window through DISPLAYCONTROL.
3. Keyboard shortcut inhibit (keyboardhook), so Win and Alt+Tab reach the session.

## M1 review (2026-11-29), all findings fixed
1. **Terminal escape injection (medium):** certificate fields, the host and username from an untrusted file and the file summary were printed raw, so a server could repaint the "Connect anyway?" prompt with escape sequences. `prompt::clean` now replaces control characters and bidi overrides.
2. **Thread/fd exhaustion from paste requests (medium):** every server data request started a reader thread with no timeout. Now one read runs at a time with a 5 s deadline (`pipe.rs`, poll-based).
3. Writers to local paste targets had no deadline: now 10 s, at most 8 in flight. 4. A panic in a FreeRDP callback poisoned the desktop lock and crashed the Wayland thread: the lock now tolerates poison. 5. With every shm buffer held by the compositor, the last update could stay unshown: a 4 ms retry timer. 6. The server cursor cache is capped at 512.
- Every function has a doc comment; rustdoc is clean; MSRV raised to 1.87. Live re-test passed (prompts, clipboard both ways, cursors).
- By design: with clipboard redirection on, the server can read local clipboard text whenever text has been copied (as with mstsc).

## M2 review (2026-11-29), since 4599c1a
Reviewed every change since the M1 review (stats hook, Display Control, system-FreeRDP support, overlay, connection bar, decorations, dynamic resolution, GPU scaling). Checked the FFI assumptions against both FreeRDP 3.32.2 and 3.33.1: GDI owns `gfx->custom` and clears it and `SurfaceCommand` on teardown; the disp interface and its `custom` pointer outlive the session loop; every callback is behind `guard`. Buffer copies (bar, overlay, cursor) stay within the shm slot and keep buffer sizes multiples of the buffer scale.
- Fixed: the window title used the `.rdp` file's host uncleaned (bidi or control characters could make the title bar and taskbar show another name); it now uses the cleaned name, as the bar and terminal already did.
- Fixed: if the client-side frame can't be created, the error was reported on every configure; it is now tried once.
- Accepted: FreeRDP's `com.freerdp.crypto` log is cut to fatal messages, which also hides detail of genuine TLS failures (the connection still fails with its own error; `WLOG_LEVEL`/`WLOG_FILTER` restore everything).
- Accepted: a dynamic-resolution request the server refuses isn't retried until the window size changes again.

- **M3 closed (2026-11-30).** The MS-RDPEMSC cursor channel (m3-05) is skipped. The host does offer it, but it carries the same pointer updates the fast path already delivers and we already show. It only helps keep cursor updates apart from graphics when graphics travel over UDP, which we don't use. FreeRDP has no client side for it, so it would need our own DVC plugin. Revisit if UDP transport comes.
  - Still to check on bare metal: zero-copy decoding (issue #2), relative mouse, shortcut capture and HiDPI.
  - Transport is TCP only: the server asks for UDP, and FreeRDP declines because our build leaves out its experimental reliable-UDP client (`WITH_RDPEUDP`). Lossy UDP isn't implemented in FreeRDP. Trying reliable UDP is [issue #4](https://github.com/HLalumiere/rustytsc/issues/4).
- **Other dynamic channels this host offers that we don't handle yet** (drdynvc debug log), for later milestones:
  - `Microsoft::Windows::RDS::Input` (touch and pen; FreeRDP has the rdpei client, not loaded yet);
  - `TextInput_ServerToClientDVC` (IME text input);
  - `Microsoft::Windows::RDS::Location`;
  - `RDCamera_Device_Enumerator` (webcam);
  - `AUDIO_PLAYBACK_LOSSY_DVC` (see issue #1);
  - `Microsoft::Windows::RDS::Notify`;
  - `Microsoft::Windows::RDS::CoreInput`.

## Live test suite
- Built (2026-11-30), see `docs/LIVE-TESTS.md`. First dry run 2026-11-30 11:25 (local time): 4 passed, 1 skipped (E6, no pointer lock on WSLg).
- Groups and test panel (2026-11-30): the 64 cases run in 26 groups, one connection each ([LIVE-TEST-GROUPS.md](LIVE-TEST-GROUPS.md)); 20 are judged from the log alone; the rest show in a panel inside the session window (Done, then Pass / Fail / Skip / Retry). Live test 2026-11-30 22:11 (local time), the multimon group on WSLg with two monitors: C2 and C5 passed through the panel, including across the window replacement on leaving and re-entering fullscreen; C6 (hotplug) skipped.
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

## M3 review (2026-11-30), since e40119f
- **Fixed, over-read on GPU-decoded AVC444v2:** NV12 chroma was split into planes exactly half the width wide. AVC444v2's combine (FreeRDP's `ChromaV2ToYUV444`) reads chroma at an offset of a quarter of the aligned width, so it could read a few bytes past each row, and past the buffer on the last one. The split planes now get half the luma stride plus margin. The combine call also skips any rectangle whose v2 reads would leave the decoded planes, whatever the decoder's layout.
- **Fixed, ack lock contention:** acknowledgements took the pipeline lock, which is held while bitmaps decode, so the session thread (which also carries input) could wait on a decode. Acks now have their own lock, which channel close also takes, so none is in flight on a closing channel.
- **Checked, no change:**
  - surface and cache bounds and memory caps (8192 per side, 3×8192² surface pixels, 64M cache pixels);
  - rectangle validation before staging and the GPU, and the GPU's own clipping;
  - duplicate surface ids;
  - cache-entry and surface lifetimes (rdpgfx's tables, freed on evict and close);
  - the queue cap (32 frames);
  - Display Control layouts (sizes clamped, monitor count capped at the server's limit);
  - relative-mouse deltas (clamped to i16);
  - transparent-cursor handling;
  - the hidden-frame click fix.

## Full code review (2026-11-30), all of our code
- **Fixed, .rdp trust bypass (confirmed):** FreeRDP's .rdp parser ends a line at a bare CR as well as LF, while ours split only on LF. A value holding a CR (`zz:s:a<CR>drivestoredirect:s:*<CR>full address:s:evil`) was one harmless entry to `assess`/`restrict` but several lines to FreeRDP. So an untrusted file could redirect every drive, turn off the certificate check and change the target while the prompt showed none of it. Lines with control characters are no longer entries, and `canonical_text` never passes one on.
- **Fixed, unbounded graphics memory:** a frame's ops were held until EndFrame with no limit. A server that never ended a frame, or sent updates that decompress to far more than they cost on the wire, could exhaust memory. The fixes:
  - batches now go out at 64 MB even mid-frame;
  - one command never uploads more than its surface, because overlapping rectangles become their bounding box;
  - the queue to the Wayland thread also stops at 256 MB.
- **Fixed, hang on exit:** if the Wayland connection dropped while the frame queue was full, the channel thread waited for room forever and the session never finished tearing down. The queue is now marked closed before disconnecting.
- **Fixed, live test results:** secrets under three characters (a two-letter domain or user) were not scrubbed; they are now removed as whole words. Bracketed IPv6 hosts are now scrubbed by their bare address too.
- **Fixed, clipboard reply order:** a server request made during a local read was failed ahead of the earlier request's data. Requests now wait and are answered in order.
- **Checked, no change:** AVC444 ChromaV1 row reads stay inside the rectangle in FreeRDP 3.33 (`y < nHeight`, C and SSE). Also checked:
  - pointer, clipboard and prompt handling;
  - certificate text cleaning;
  - the credentials pipe;
  - `/` command lines in .rdp files (off in our FreeRDP build, and stripped anyway).

## M4 audio diagnosis (2026-11-30, issue #1)
Two logged sessions, WSLg, music and video with sound: one on the GPU pipeline, one on the CPU renderer (`RUSTYTSC_RENDERER=shm`).
- **The crackle and the large audio/video desync from Nov 29 no longer reproduce on either renderer.** Both are gone since Stage B and frame pacing; the likely cause was the old free-running frame acknowledgements piling up video, plus the CPU load at the time. All that is left is a very occasional, barely audible skip.
- **What FreeRDP's rdpsnd logs:**
  - format: AAC, quality mode 2;
  - blocks: one every 20–24 ms (about 2,000 over 45 s), none missing;
  - arrival gaps: 99.7% under 40 ms, the worst 47 ms;
  - no underrun or overrun messages.
- **Format renegotiation:** the server renegotiates formats when a new stream starts, which leaves a 2 s gap.
- **What the log can't show:** FreeRDP doesn't log PulseAudio underflows. So the remaining skip, which fits the 100 ms buffer on WSLg's two audio hops, can only be measured by our own playback device (M4 step 2), which counts underruns.
- **WSLg has no PipeWire daemon**, only a PulseAudio server at `/mnt/wslg/PulseServer`. Our device therefore needs its PulseAudio backend for WSLg and PipeWire for bare metal. The development libraries for both are installed (`libpipewire-0.3` 1.0.5, `libpulse` 16.1).
- **Our own playback device (2026-11-30):**
  - FreeRDP loads it (`Loaded rustytsc backend for rdpsnd`), and live playback sounds good: AAC decoded to 44.1 kHz stereo, a 150 ms buffer, 1,830 blocks, no overruns or dropped blocks.
  - Still to check: G5 (10 minutes, underruns stay at 0, drift within ±0.5%) and bare-metal PipeWire.
  - Left in M4 audio: format preference (plan step 7) and microphone input.
- **Microphone (2026-11-30): works through FreeRDP's own audin channel and PulseAudio**, verified live on WSLg.
  - The server offered 30 formats and picked AAC, in 10 ms packets.
  - No device of our own is needed: capture has no jitter problem on our side.
  - An untrusted file needs `--allow=microphone` (live tests G6, G7).

## M4 drives (2026-11-30)
- **Fixed before it could bite: FreeRDP would share `/` for mstsc's `drivestoredirect:s:*`.** WinPR's drive list on Linux is just `/`, and `redirectdrives:i:1` without a list means the same thing. A Windows letter or a missing folder failed the whole connection. `drives_for_linux` (crates/freerdp/src/settings.rs) now rewrites the value first:
  - `*` becomes `%;DynamicDrives`: home, plus removable media from /run/media, /media and /mnt as they appear. On WSL that includes the Windows drives under /mnt.
  - Windows letters and missing folders are skipped, with a note.
- Verified live on WSLg: home, c, d, wsl and wslg are registered, and files copy both ways (live tests I1, I2).
- **Fixed, audio off by default:** a file without `audiomode` got FreeRDP's default (no playback, the "fake" backend). mstsc's default is to play locally, and that is now our default too (live test G8).

## M4 printers (2026-11-30)
- **Nothing new in the client.** FreeRDP redirects every local CUPS printer for `redirectprinters:i:1`: one unnamed printer device, the default printer marked. Our trust rules keep it off for an untrusted file unless `/allow:printers` names it (live test A10 checks it stays off).
- **On WSL:** `sudo apt-get install cups printer-driver-cups-pdf` gives a `PDF` printer, the default, writing to `~/PDF`.
- **Verified live (J1, 2026-11-30 23:59):** the printer showed on the remote as a redirected printer, and a page printed from remote Notepad arrived as a PDF in `~/PDF`.
- **A harmless warning:** FreeRDP's CUPS backend logs `cupsFinishDocument returned client-error-bad-request` when it closes the job. The document was already accepted, and it prints.
- The runner's `printers` capability counts CUPS queues (`lpstat -e`); J1 is skipped without one.

## M4 cameras and USB devices (2026-12-08)
- **FreeRDP misread mstsc's values.** Its `.rdp` reader hands `camerastoredirect` and `usbdevicestoredirect` to the channels as `device:<value>`: the camera channel ignores it and shares every camera for any value; the USB channel honours only `*`, and then only for devices plugged in after the session starts. `crates/freerdp/src/devices.rs` now translates both, and FreeRDP never sees the keys:
  - cameras: `*` shares every camera (V4L2). A file naming Windows cameras shares none, with a note: FreeRDP's camera channel can't pick one, and sharing all would give more than asked;
  - USB: `*` shares the devices present now (by bus and address) and those plugged in later, keeping local what mstsc keeps local (audio, HID, storage, hubs, smart cards) and, while cameras are shared, video devices too, so a camera isn't shared twice. Instance IDs (`USB\VID_046D&PID_0825\...`) and `vid:pid` pick devices. An exclusion (`-...`) turns hot-plugging off, since FreeRDP's can't leave devices out. Windows device classes (`{GUID}`) are skipped with a note;
  - the session warns when a shared device can't be opened (libusb needs write access to `/dev/bus/usb/BBB/DDD`).
- **Cameras live on WSLg (L1, 2026-12-08):** a USB camera attached with usbipd-win showed on the remote, and its preview played in Settings, Privacy & security, Camera (960×540). The Camera app stayed black: it asks for the largest size, 1920×1080, and over USB/IP those frames arrive cut short (V4L2 marks them as errors, no JPEG end marker; 0 of 12 cut at 640×360, 3 of 12 at 1280×720, 12 of 12 at 1920×1080, measured with a small V4L2 grabber), so FreeRDP's MJPEG decode fails on each. A WSL limit, not ours; on bare metal 1080p arrives whole.

## M4 rich clipboard (2026-11-30)
- **Text, HTML, RTF and images** cross both ways (crates/session/src/clipformat.rs, app/clip.rs):
  - "HTML Format" ↔ `text/html`, converting the CF_HTML offset header;
  - "Rich Text Format" ↔ `text/rtf`, passed through;
  - images: "PNG" ↔ `image/png`, or CF_DIB/DIBV5 converted to and from PNG on a helper thread. A local image is offered as PNG and CF_DIB.
  - One server request runs at a time; responses carry no format id, so they are checked against the request in flight. Data is capped at 64 MB, images at 64 megapixels.
- **Verified live on WSLg:**
  - remote RTF to local (52 KB, a Word table);
  - remote PNG to local;
  - local PNG and HTML pasted on the remote.
- **Remote HTML never arrives from this host:** the server's list for a Word copy has RTF but no "HTML Format". That matches the "Restrict clipboard transfer from server to client" policy at its text, images and RTF level.
- **`--debug=clip`** logs the clipboard's format lists, requests and data sizes. Live tests F4 and F5 cover this.
- **Next:** file copy through FreeRDP's file-contents helper.
- **File copy (2026-11-30), both ways, verified live on WSLg.** It goes through FreeRDP's file helper (crates/freerdp/src/clipfiles.rs):
  - **Remote to local:** the server's "FileGroupDescriptorW" list becomes files under FreeRDP's FUSE mount (`/tmp/FreeRDP.<pid>...`), offered as `text/uri-list` and `x-special/gnome-copied-files`; contents stream on read.
  - **Local to remote:** a local uri-list becomes the packed list, and the helper serves the file contents (`/etc/hostname` copied to the remote desktop).
- **Our channel callbacks find their context through a table**, since the helper owns cliprdr's `custom`. The capability flags (stream file clipping, locking, huge files) go both ways. Live test F6.
- **10-minute playback check (G5, 2026-11-30, WSLg): passed.** Final overlay reading: 44.1 kHz stereo, buffer 168 of 150 ms, 143 ms device, drift -0.35%, 0 underruns. Two things to watch:
  - **Device latency:** WSLg's PulseAudio holds about 143 ms, not the 40 ms we ask for, so sound is heard about 310 ms after it arrives. Wave Confirm reports that, so the server keeps video in step.
  - **Drift:** the correction settled at -0.35%, close to the ±0.5% limit. WSLg's audio clock runs slow against the server's; a larger mismatch would drain the buffer. Re-check on bare-metal PipeWire, which has a real sound card clock, before considering a wider limit.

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

## Audio: WSLg's output delay (2026-12-02)
- **Cause found: two clock syncs fighting in the WSL VM.** WSL syncs the VM's clock to Windows by itself; perf shows a process outside the distro adjusting it every 8 s. Ubuntu's `systemd-timesyncd` syncs it to internet time every 32 s. Each corrected the other's changes until WSL's sync had the kernel tick at 10175 to 10193 µs instead of 10000. That runs the VM clock about 2% fast: 61.41 s for 60 s measured by Windows.
  - WSLg's PulseAudio produces sound on the VM's clock and Windows plays it on its own, so the sound to Windows piled up by about 17 ms each second. It stopped growing at about 1.3 s, and from then on WSLg took audio slower than real time, so our buffer overflowed. That is what failed G1 twice: sound out of step, 27 overflows, a 1.4 s device delay. It is probably also microsoft/wslg#908 ("Choppy sound with WSLg"), where one user found that stopping timesyncd helped.
  - Resetting the tick by hand didn't last: it was back to 10186 within minutes.
  - **With timesyncd stopped**, WSL's sync set the tick back to 10000 within 40 s, and it stayed there. The VM clock then matched Windows to within 0.03%. The delay held at 54 to 82 ms over 90 s, after a start-up bump to 239 ms. **G1 passed:** sound in step, no drift, the device figure under 100 ms.
  - So on WSL, timesyncd should be off: WSL keeps the clock in step with Windows by itself. The README says how.
  - **Reported upstream:** [microsoft/WSL#42426](https://github.com/microsoft/WSL/issues/42426), with WSL's logs. G1 was run once more with timesyncd turned back on, while WSL's logs were collected for that report; it passed.
- **A little static, almost inaudible, when sound first started** (the passing G1 run). It isn't WSLg's start: a plain tone through a freshly resumed WSLg output started clean. `RUSTYTSC_DEBUG=audio` now records the first 10 s of sound as received and as played. In the next session the static didn't recur. The recordings showed the player passing the server's audio through faithfully: it starts 160 ms later (the buffer), fades in over 5 ms, and drifts by a few samples under drift correction, with a residual of 0 to 2%. The first 50 ms of the server's sound had more high-frequency content than later on (17.7% against 2.8% of its energy), and the output carried it unchanged. If the static comes back, record that session and compare.
- **Tried and removed: releasing the sound device after a silence** (9f0281c, 47dc297). The idea was to let WSLg's PulseAudio suspend `RDPSink` and reset its delay. Live test G9 showed it never triggered: the server streams silence while a video is paused instead of stopping. A suspend also didn't help, because the delay grew from the VM's clock, not from the sink's state.
- **FxSound as Windows' default output:** measured at the same time, before the clock was found. The delay swung between 96 and 527 ms, against 47 to 79 ms on the real device, but the clock fight was going on during both runs. Whether FxSound adds swings by itself is unconfirmed: worth re-measuring with timesyncd off.
- **Changed: the device delay told to the server is the median of the last 10 s** (read every 100 ms). The server times video by it, so swings in the raw figure would throw the picture out of step. Swings shorter than 5 s don't show, and a lasting change is followed within 5 s. The overlay shows the same figure.
- **Profile after the audio changes** (2026-12-02, release build, timesyncd off, same five scenarios). Each figure is CPU in % of one core, against the last run before the changes:

  | Scenario | Before | After |
  |---|---|---|
  | idle | 6.3 (0.2 the run before) | 0.3 |
  | typing | 9.1 | 8.2 |
  | drag | 12.5 | 12.6 |
  | video | 12.3 | 10.5 |
  | scroll | 16.1 | 17.0 |

  The audio thread takes 0.3 to 0.5%, as before (0.3 to 0.4%). The 10 s median of the device delay doesn't show in the profile. `Buffer::pull`, the interpolation, is 0.9% of the video samples, about 0.1% of a core. Every difference is within run-to-run noise.
