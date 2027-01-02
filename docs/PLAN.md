# rustytsc — Wayland-native RDP client with full mstsc parity

## Context
Linux RDP clients (xfreerdp, sdl-freerdp, Remmina, GNOME Connections) don't match mstsc.exe on the things power users depend on. They have no true multi-monitor fullscreen on Wayland (one fullscreen surface per output, monitor layout sent to the server). They render mostly on the CPU. And their .rdp file support is partial. The goal is a client that opens any standard `.rdp` file, spans or selects monitors like `/multimon` and `/span`, renders on the GPU with low latency, and supports every RDP feature that can work on Linux.

Decisions already made:
- **Protocol:** FreeRDP 3 (libfreerdp3/libwinpr3) used as a library.
- **Client language:** Rust. Session windows use raw `wayland-client` plus EGL/GLES. GTK4/libadwaita is used only for the app (the dialog, the manager and its tabs).
- **Dev environment:** bare-metal Ubuntu 26.04 since 2026-12-25 (GNOME, an NVIDIA GPU, four monitors); WSL2 (WSLg) before that. Both stay supported.

## Architecture

### Process model (same as mstsc)
- `rustytsc` launcher: parses the command line, shows the GTK4 dialog, then starts one **session process per connection**. (Approved 2026-12-08: it becomes one app instance with a connection manager and tabs, each connection still its own process; see "The app" below.) A crash in one session doesn't affect the others, and each session gets its own clean `wl_display`.
- `rustytsc-session`: connects, renders and handles input. It talks to the launcher over a small IPC socket for credential and cert prompts. The prompts appear in GTK, but the session itself has no GTK dependency. Started alone, it asks in the terminal instead. (Built 2026-12-08: crate `promptproto`; the launcher hands each session one end of a socket pair as `--prompt-fd=N`, the lowest descriptor free in the launcher, so descriptors the launcher itself was handed pass through to the session.)

### Cargo workspace layout
```
crates/
  freerdp-sys/    bindgen over freerdp3 + winpr3 + freerdp-client3; build.rs builds the vendored FreeRDP (git submodule, pinned 3.35.1) via the cmake crate with chosen CHANNEL_*/WITH_* flags, or links the system's (--features system)
  freerdp/        safe wrapper: instance lifecycle, settings from .rdp files, callback trampolines, the GPU graphics pipeline's channel side, our rdpsnd device, RAIL, location, device translation (drives, cameras, USB)
  rdpfile/        .rdp parser/writer (UTF-16LE/UTF-8, BOM, every known key, round-trips unknown keys, trust rules, signed .rdp verification)
  remote/         what a session shares with any protocol, with none in it: input, graphics operations, the pointer, the clipboard, credentials, trait Backend (a connection), Capabilities (docs/PROTOCOLS-PLAN.md, V1)
  layout/         Wayland outputs → RDP monitor array (pure logic, heavily unit-tested)
  rfb/            the RFB protocol (VNC), client side, our own
  spice-sys/      raw bindings to spice-client-glib, loaded when a SPICE connection is made
  spice/          SPICE sessions through spice-client-glib
  tls/            TLS to a server whose certificate the user may judge (VNC, SPICE, Proxmox)
  proxmox/        the consoles of Proxmox VE's machines: its API's sign-in, and VNC inside a WebSocket
  media/          H.264 (AVC420/AVC444) and HEVC decoding through libavcodec: NVDEC, VA-API, software
  audio/          playback: adaptive jitter buffer, drift correction, PipeWire and PulseAudio output
  session/        the rustytsc-session binary: Wayland windows and input, clipboard, cursors, EGL/GLES rendering, connection bar and overlay, RemoteApp windows, prompts, keyring, CLI
  livetest/       live test generator, runner and sanitiser
  panelproto/     messages between the live test runner and the session's test panel
  promptproto/    messages between the launcher and a session it started (prompts and status, one line each over a socket passed as --prompt-fd)
  hostproto/      messages between the app and a session it shows in a tab or a window of its own
  directory/      the encrypted connections directory: file format, key slots, tree and inheritance
  bundle/         the AppImage's own files: where its libraries find them
  launcher/       the rustytsc binary: GTK4 + libadwaita connection dialog with mstsc's tabs (built from a settings table that edits the .rdp file in place), Default.rdp, recent computers, files it saved (trusted), one session process per connection with its prompts as dialogs
```

### Multi-monitor fullscreen
1. Enumerate `wl_output` using `xdg-output` (logical position and size), `wl_output` mode (physical pixels), and the scale. `layout` builds the RDP monitor list (TS_MONITOR_DEF plus MONITOR_ATTRIBUTES: physical size in mm, orientation, desktop and device scale factors). Primary goes at (0,0). Gaps and overlaps that fractional scaling creates are normalized into a contiguous layout in physical-pixel space.
2. Honor the `.rdp` keys `use multimon`, `selectedmonitors`, `span monitors`, `screen mode id`, `desktopwidth/height`, `smart sizing`, `dynamic resolution` and `desktopscalefactor`.
3. Create one `xdg_toplevel` per selected output and call `set_fullscreen(output)` on it. All of them share one EGL context. Each surface shows its sub-rect of the remote desktop. With GFX, the surfaces are mapped through `MapSurfaceToOutput`/`ScaledOutput`. `wp_viewporter` and `wp_fractional_scale_v1` give pixel-exact output. Surface size is never resampled unless smart sizing is on.
4. Input coordinates are translated as surface-local plus monitor origin, giving desktop coordinates. The compositor moves the pointer across outputs, and enter/leave events track which surface has it.
5. Output hotplug or mode change triggers a new layout, sent over the DISPLAYCONTROL channel (dynamic, no reconnect). If the server lacks DISPLAYCONTROL, the client reconnects.
6. The connection bar (pin, minimize, restore, close, connection quality, statistics) is a `wl_subsurface` overlay on the primary output, drawn with Cairo + Pango (cairo-rs/pango crates; the same system libraries GTK4 uses, so desktop fonts and full text shaping) into an shm buffer on that subsurface. Its **statistics** button toggles a debug overlay showing: negotiated codec (AVC444/AVC420/Progressive/Planar/...) and color format, decode path (VA-API zero-copy, FFmpeg software, CPU), renderer (EGL/GLES with GL vendor and renderer, or shm), frame rate (server frames received and frames presented), incoming bitrate and bytes per frame, round-trip time and bandwidth from network autodetect, frame-acknowledge queue depth and dropped frames, desktop size, monitor layout and scale, and active channels (clipboard, audio, drives, ...). Hotkey: Ctrl+Alt+Shift+F12 (configurable). Counters are kept cheaply in the session at all times; the overlay only reads them once per second.

### Rendering pipeline (two stages)
- **Stage A (correctness first):** FreeRDP GDI plus the GFX pipeline (`gdi_graphics_pipeline_init`) decodes every codec (Planar, ClearCodec, Progressive/RemoteFX, AVC via FFmpeg/OpenH264) into the GDI primary buffer. On `EndPaint`/`UpdateSurfaces`, only the damaged rects go to GL textures (PBO uploads), then each output is presented.
- **Stage B (accelerated):** hook `RdpgfxClientContext` surface commands. AVC420/AVC444 go to `media` (VA-API, then dmabuf, then `EGL_EXT_image_dma_buf_import`). The YUV444 recombination for AVC444 happens in a shader. Other codecs keep using CPU decode into per-surface textures. Surfaces are composited on the GPU using GFX surface-to-output mappings. Frame pacing uses `wl_surface.frame` and `wp_presentation`, with RDPGFX FrameAcknowledge queue depth tuned for latency. The fallback chain is VA-API, then FFmpeg software, then OpenH264.
- **Stage B design (M3, from the profile in docs/STATUS.md):** our own `RdpgfxClientContext` callbacks replace `gdi_graphics_pipeline_init` when EGL works. GDI stays for shm and for sessions without GFX.
  - The channel thread validates each PDU, decodes CPU codecs with FreeRDP's codec APIs into staging buffers, and batches `Op`s per frame. The ops are Reset, Create, Delete, Map, Upload, Video, Alpha, Fill, Copy, ToCache, FromCache and Evict.
  - The main thread runs each batch on GL. Surfaces and cache slots are textures, and mapped surfaces are composited into one desktop-sized texture that every window draws through its view.
  - There is one EGL context, made current on each window's surface in turn.
  - Phases:
    1. The pipeline itself, with CPU codecs (H.264 still through FreeRDP to BGRA).
    2. Our own libavcodec decode (`crates/media`): YUV to RGB runs in a shader with FreeRDP's integer formula, and since 2026-12-26 the AVC444 combine does too (before, on the CPU with `YUV420CombineToYUV444`).
    3. FFmpeg hwaccel decode (NVDEC/CUDA, VA-API), downloaded as NV12 where it can't be drawn in place.
    4. Frame pacing: acks after presentation.
    5. Bare-metal zero-copy, VA-API through dmabuf and NVDEC through CUDA's GL interop (built 2026-12-26, [issue #2](https://github.com/HLalumiere/rustytsc/issues/2)).
- **Codecs are the server's choice.** The only video codecs in the public MS-RDPEGFX spec are H.264 (AVC420/AVC444), and both FreeRDP and Windows servers negotiate those. HEVC appears only between Microsoft's own cloud GPU hosts and clients, undocumented. **Since 2026-12-31 it is taken, where it is turned on and the GPU decodes it** (`WITH_GFX_AZURE`, in FreeRDP since 3.34, takes its messages apart; `media` decodes it): 4:2:0, and 4:4:4 for itself. A server may also send full colour in two 4:2:0 pictures, for cards that encode no 4:4:4, as AVC444v2's messages. **It is agreed on by a capability set of our own alone** (`crates/freerdp/src/gfx.rs`, `OURS`; the user, 2027-01-02): Microsoft's versions for it, 11.1 to 11.5, aren't written down and were never tried, so no server is offered them. A system's FreeRDP is used without it. (`WITH_GFX_AV1` is a FreeRDP-only extension that Windows servers don't send: it stays off.)
- Pointer: server cursor bitmaps become `wl_surface` cursors (scaled per output). `wp_cursor_shape_v1` is used for system cursors. Shapes and positions come on the main channel or, when the server opens it, on the mouse cursor channel (MS-RDPEMSC, our own client: FreeRDP has only the server side; done 2026-12-19). Windows opens it and then sends every pointer update there, which lets them travel over UDP.

### Input
- Keyboard: `wl_keyboard` evdev keycodes map to RDP scancodes (FreeRDP's evdev table). Lock keys are synced. Unicode input mode is the IME fallback. `keyboardhook` uses `zwp_keyboard_shortcuts_inhibit_v1` so Win, Alt+Tab and similar keys go to the remote session. Ctrl+Alt+Home releases the grab, as in mstsc.
- Mouse: absolute positions, high-res wheel (`axis_value120`), horizontal wheel, extended buttons. The relative mouse extension uses `zwp_relative_pointer_v1` and `zwp_pointer_constraints_v1`.
- Touch and pen: `wl_touch` and `zwp_tablet_v2` feed RDPEI (multitouch and pen, with pressure and tilt).

### Audio playback (M4; fixes issue #1, crackling)
Until M4, playback is FreeRDP's `rdpsnd` with its PulseAudio backend at the default 100 ms buffer and every format offered. On WSLg that audio also goes back to Windows over WSLg's own RDP link. Playback crackles ([issue #1](https://github.com/HLalumiere/rustytsc/issues/1)). M4 replaces the backend with our own:
1. **Diagnose first** (done 2026-11-30, docs/STATUS.md "M4 audio diagnosis"). Logged sessions (`WLOG_FILTER=com.freerdp.channels.rdpsnd.*:DEBUG`; the wildcard must be a whole segment) showed the crackle and A/V desync gone since Stage B; only a rare faint skip remained, which FreeRDP cannot log.
2. **Our own rdpsnd device** (done): `crates/freerdp/src/audio.rs` puts an add-in provider in front of FreeRDP's static table, so `rdpsnd` with `sys:rustytsc` (static and dynamic) loads our device. FreeRDP still negotiates formats and decodes them (AAC and others) to 16-bit PCM; the device hands that to the handler's `AudioOutput`. The `audio` crate plays it through PipeWire's own API where PipeWire runs (`crates/audio/src/pipewire.rs`: libpipewire loaded at run time, a `pw_stream` whose process callback pulls from the jitter buffer, its delay from `pw_stream_get_time_n`), else through libpulse-simple (WSLg has only a PulseAudio server). pipewire-pulse alone added 10 to 40 ms over the native stream on a VMware VM (76 to 104 ms against a steady 65 ms). `RUSTYTSC_AUDIO_OUTPUT=pulse|pipewire` picks one; `--audio-backend=freerdp` restores FreeRDP's backend.
3. **Jitter buffer** (done, `crates/audio/src/buffer.rs`): blocks are queued by the server's `wTimeStamp`, with a target fill level. Playback starts only once the buffer reaches the target. The target adapts (done 2026-12-19): `--audio-latency=<ms>` (default 150) is the most it holds and where it starts; it follows the deepest dip of the fill below its average over the last 20 s (half again, plus 20 ms, at least 40 ms), rises at once for a deeper dip and by half on an underrun (held 20 s), and comes down a quarter of the way (at least 10 ms) each second on a steady feed. The fill follows by cutting whole pitch periods (2.5 to 15 ms, cross-faded, at most one every 40 ms) where the sound repeats or is quiet, as WebRTC's "accelerate" does, and by drift correction where it doesn't.
4. **Drift correction** (done; Catmull-Rom interpolation at the fractional read position): the fill level is measured against the target, and the resampling ratio is nudged by up to ±0.5% (inaudible), so the buffer neither runs dry nor grows during long sessions. Dropping or repeating samples is not used.
5. **Underruns** (done; counted only when audio resumes within a second of running dry and the server didn't close the stream, so the end of a sound isn't one; sounds shorter than the target start after a target's worth of quiet): when the buffer runs dry, play silence with a short fade instead of pops, then refill to the target before resuming. Underruns are counted.
6. **Wave Confirm** (done: the device returns buffer fill plus PulseAudio latency, which rdpsnd adds to its confirm timestamp): report the time each block is actually played, so the server's audio/video sync and its bitrate adaptation see real latency.
7. **Formats and quality** (done 2026-12-19): the server chooses the format from those the client can play (FreeRDP passes on every one it decodes, in the server's order); the client's say is the quality mode it reports (MS-RDPEA's Quality Mode PDU). The session sends the file's `audioqualitymode` (0, the default as in mstsc: the server adjusts to the connection; 1 medium; 2 high), where FreeRDP alone always said high. It logs the format the server sends ("audio: the server sends …"). No resampling of our own: the player plays at the stream's rate, and PipeWire or PulseAudio converts it with their own resamplers.
8. **Statistics overlay** (done): an audio line with format, buffer fill, drift correction and underruns.
9. **In step with the picture** (done 2026-12-19, as far as the client can tell): Windows doesn't line the desktop's video up with its sound (docs/STATUS.md, "Why Windows doesn't make up for the delay"). The session times each picture from its StartFrame to the compositor's frame callback after the swap that shows it, and the sound waits at least that long; that part is a few milliseconds. Most of the picture's delay is Windows' own (capture and encoding) and can't be measured: the StartFrame time stamp would tell, but Windows doesn't stamp it from its clock. `--audio-delay=<ms>` (the launcher's "Sound delay", default 0) holds the sound at least that long, from arrival to the speaker, for when the sound still comes first.

Verification: a 5-minute music clip and system sounds with no audible crackle on WSLg and on bare-metal PipeWire, zero underruns in steady state, and buffer fill stable over a 1-hour session.

### Feature matrix (everything FreeRDP exposes, wired to .rdp keys)
| Area | Implementation |
|---|---|
| Auth | NLA/CredSSP (NTLM, Kerberos via MIT krb5), TLS, RDSTLS, smartcard logon (PC/SC), Entra ID/AAD (`enablerdsaadauth`, browser OAuth flow), restricted admin, Remote Credential Guard (where FreeRDP supports it), auto-reconnect, cert validation UI with a trust store |
| Credentials | Secret Service/libsecret storage, `prompt for credentials`, `username`, `domain` |
| Gateway | RD Gateway over HTTP/WebSocket and RPC; `gatewayhostname`, `gatewayusagemethod`, `gatewaycredentialssource`, separate gateway credentials |
| Graphics | GFX AVC444/AVC420/Progressive, `compression`, `session bpp`, `connection type`/auto-detect, bandwidth autodetect, `disable wallpaper/themes/...` |
| Audio | rdpsnd out and audin in via PipeWire; `audiomode`, `audiocapturemode`, `audioqualitymode` |
| Clipboard | CLIPRDR ↔ `wl_data_device`: text, HTML, RTF, images, files (FreeRDP's FUSE file-contents helper; where it can't mount, as in the Flatpak, copied when pasted) |
| Devices | drives (`drivestoredirect`, including dynamic drives), printers (CUPS), smartcards, USB (urbdrc/libusb, `usbdevicestoredirect`), serial/parallel ports, cameras (RDPECAM/V4L2, `camerastoredirect`), location |
| RemoteApp | RAIL: each remote window is its own xdg_toplevel with app_id, title and icon; `remoteapplicationprogram/args/cmdline` |
| Session | `/admin` (console), `alternate shell`, `shell working directory`, `loadbalanceinfo`, `kdcproxyname`, `negotiate security layer`, `enablecredsspsupport` |
| Files | signed .rdp (`signature`/`signscope`) verification with publisher prompt, RD Web feed subscription (.wcx/webfeed) later |

**Can't match on Linux (documented, not attempted):** absolute RemoteApp window placement (Wayland compositors own window positions); keyboard shortcut capture on compositors without shortcuts-inhibit; Teams/AV redirection (proprietary). WebAuthn redirection, which this list originally included, is supported: FreeRDP 3.33 ships the `rdpewa` channel (libfido2), and it is enabled in the vendored build.

### .rdp files and CLI compatibility
- `rdpfile` has a full key table (type `s`/`i`/`b`) and keeps unknown keys and their order when round-tripping. Its typed `RdpConfig` is applied to `rdpSettings` through `freerdp`.
- CLI mirrors mstsc: `rustytsc [file.rdp] [/v:host[:port]] [/g:gw[:port]] [/admin] [/f] [/w: /h:] [/public] [/span] [/multimon] [/l] [/edit file] [/prompt] [/remoteGuard] [/restrictedAdmin]`. `/l` lists monitors with the IDs `selectedmonitors` uses.
- Desktop integration: `.desktop` file plus the `application/x-rdp` MIME association, so double-clicking a file connects.

## The app: settings catalog, connections directory, manager and tabs (approved 2026-12-08)
Agreed with the user: one rustytsc app instance (single instance over D-Bus) for the dialog, the manager and every tab, with each connection still its own `rustytsc-session` process; settings inherited down the directory tree with per-setting overrides; the directory opened by a key in the desktop keyring, a master password optional; passwords kept in the directory. Defaults the user accepted: start in the plain dialog (remember the last mode); files open in a tab while the manager is open; single-monitor full screen stays in the tab; imports of `.rdp` files and folders first; AES-256-GCM (OpenSSL) and Argon2id (`argon2` crate).

### 1. Process model

```
rustytsc  (one per user session; GApplication, unique D-Bus name)
 ├─ plain dialog window   (mstsc's dialog, as built)
 ├─ manager window        (tree on the left, tabs on the right)
 ├─ the directory         (decrypted in this process only, in Zeroizing memory)
 └─ for each connection:
      rustytsc-session  --prompt-fd=N  [--host-fd=M]  runtime.rdp
         prompt socket (promptproto): questions, status, credentials handed over
         host socket (new hostproto, only for tabs): frames, input, cursor, clipboard
```

- **Single instance:** application id `io.github.hlalumiere.rustytsc` on D-Bus, with `HANDLES_COMMAND_LINE`. A second `rustytsc file.rdp`, `/v:`, `/edit` or `--manager` hands its arguments and working directory to the running instance, then exits. The Wayland app_id rule stays as now (`rustytsc` on WSL).
- **Sessions stay separate processes,** started as now. A session started **for a tab** also gets `--host-fd`. It then makes no window of its own until it detaches (full screen on several monitors, RemoteApp, "open in own window", or the app going away).
- **If the app dies,** a hosted session sees its host socket close and **detaches into its own window**, where it keeps running. It refuses any later question, because there is no terminal to ask on.
- **If a session dies,** only its tab changes: "The session ended unexpectedly", with Show Log and Reconnect.

### 2. Every connection option
Done (P1): one settings catalog as the source of truth (2.1), what goes in it (2.2), and how the dialog makes it easy (2.3). The design as approved is in [archive/PLAN-APP-P1-P3.md](archive/PLAN-APP-P1-P3.md).

### 3. The encrypted connections directory
Done (P3): the file format (3.1), keys, the keyring and memory (3.2), and inheritance (3.3). The design as approved is in [archive/PLAN-APP-P1-P3.md](archive/PLAN-APP-P1-P3.md).

### 4. The manager and the plain dialog

- **The plain dialog** is mstsc's dialog as built, using the catalog. Its menu adds "Save to Directory" and "Open Connection Manager". A connection already open is saved from its window's menu or its tab's button.
- **The manager window** (libadwaita):
  - **Left: the tree.** A `GtkListView` over a `GtkTreeListModel` of groups and connections, as deep as wanted, with a search box that filters by name, host or notes. Drag and drop moves items and reorders them. The context menu offers: connect (in a tab or its own window), full screen, edit, duplicate, new connection or group here, move, export, delete (asks first). Each connection shows its state (connected, reconnecting, detached).
  - **"Active sessions"** is a section above the tree listing every running session, including RemoteApp and detached ones, with focus and disconnect.
  - **Right: an `AdwTabView` with an `AdwTabBar`.** With no tabs, it shows the selected item's details and a quick-connect box. (Live tab thumbnails, `AdwTabOverview`, were dropped by the user on 2026-12-18: not needed.)
  - **The editor** for a connection or group has the catalog pages with inherit toggles, opened as a pane or a dialog. Groups use the same editor, minus per-connection rows.
- **Closing the manager with sessions running** asks: disconnect them all, move them to their own windows, or cancel. (Done 2026-12-18 for its tabs, live case U23; sessions in windows of their own aren't the manager's and go on.)
- **Settings for the app itself** (start mode, where files open, auto-lock, directory password) live in a small preferences dialog, stored in `~/.config/rustytsc/app.toml`. (Done 2026-12-18, with minimizing the manager and the dialog to the notification area; live case U24.)

### 5. Tabs with viewports

#### 5.1 The host protocol (`crates/hostproto`, new)
This is a second socket pair, `--host-fd`, binary with descriptor passing (SCM_RIGHTS). Messages are length-prefixed, validated, with a size limit.

- **Session → app:**
  - `Hello` (formats, whether it can export dmabuf);
  - `Buffers` (a pool of 2–3 buffers: memfd or dmabuf, size, stride, format, modifier);
  - `Frame` (buffer index, damaged rectangles, serial);
  - `Cursor` (image or shape, hotspot) and `CursorHidden`;
  - `Overlay` (the statistics overlay as its own image and position);
  - `ClipOffer` and `ClipData`; `Title`;
  - `HoldPointer`: free, kept inside, or locked (answered with `PointerHeld`); `Detached` and `Attached`.
- **App → session:**
  - `Size` (device pixels and scale);
  - `Focus` (with the keys held and the lock keys' state) and `Locks` (a lock key changed while focused);
  - `Key` (evdev code), `Pointer`, `Button`, `Axis` (value120), `Relative`, `PointerHeld`, `Touch` and `Tablet`;
  - `Release` (buffer index); `Dmabuf` (the app can draw the session's GPU buffers, or can't);
  - `ClipOffer`, `ClipRequest` and `ClipData`;
  - `Detach` (full screen on these monitors, own window), `Attach`, `SmartSizing`, `Stats`, `SendKeys` (Ctrl+Alt+Del and the like), `Disconnect`.

#### 5.2 Frames
- **The session still renders.** It uses its EGL context, scaler and smart sizing as now, at the tab's size in device pixels, into a small pool of buffers instead of a window. The app shows them 1:1, so no second scaling pass happens and the quality work on scaling is kept.
- **Path 1, shared memory (works everywhere, WSLg included).** The session reads back only the damaged rectangles into a memfd. The app uploads only those rectangles into its own texture in a `GtkGLArea`. (GTK 4.14 can't update part of a memory texture; GTK 4.16's `GdkMemoryTextureBuilder` can, so that path becomes simpler where 4.16 exists.)
- **Path 2, dmabuf (bare metal; done 2026-12-26).** The session draws into textures it exports (`EGL_MESA_image_dma_buf_export`), and the app imports them (`EGL_EXT_image_dma_buf_import`) and draws them in the same `GtkGLArea`: nothing is copied. Each side waits for the other's GPU work itself, as NVIDIA's driver does no implicit synchronization: the session sends a frame once its fence (`EGL_ANDROID_native_fence_sync`) says it is drawn, and the app releases a buffer once its own drawing from it is done. This differs from the first plan (`GdkDmabufTextureBuilder` in a `GtkGraphicsOffload`): one drawing on the GPU remains, and in return the scaling, the panels, the odd widths and the shared-memory path stay one piece of code. Offloading to the compositor can still come.
- **A session starts on path 1 and moves to path 2** when the app says it can draw such buffers (`ToSession::Dmabuf`); if either side fails at it, or the GPU is lost, it goes back. The statistics overlay shows which. `RUSTYTSC_TAB_SHARE=0` in the app's environment keeps path 1.
- **GTK draws with its GL renderer** (`GSK_RENDERER`, unless set; from GTK 4.16 on, where Vulkan became the default). Its default where the GPU has Vulkan takes every GL picture over to Vulkan, about 4 ms of CPU a frame with NVIDIA's driver.
- **Pacing:** the session renders the next frame only after the app has released a buffer (`Release` sent after GTK presents it). The FrameAcknowledge pacing from M3 then follows the tab's real presentation.

#### 5.3 Input in a tab
- **Keyboard:** GTK key events carry the hardware keycode (evdev + 8), sent as evdev codes and mapped by the session's existing `keymap`. Lock states come from `GdkDevice`. Following `keyboardhook`, the app calls `gdk_toplevel_inhibit_system_shortcuts` while the viewport has focus, so Alt+Tab and Win go to the remote. Ctrl+Alt+Home gives keys back, as in mstsc. Ctrl+Alt+Break toggles full screen, and the app's own shortcuts work only while keys are given back.
- **Mouse:** positions in widget coordinates, sent with the scale. Every button. Smooth and high-resolution scrolling turned into value120.
- **Touch and pen:** `EventControllerLegacy` for touch, and `GestureStylus` for pressure and tilt.
- **Relative mouse:** GTK has no pointer lock. The app binds `zwp_pointer_constraints_v1` and `zwp_relative_pointer_v1` itself, on GTK's own Wayland connection (through `gdk4-wayland`, with a separate event queue; `ptrlock.rs`, done 2026-12-26). Where that fails, the log says why, and the session's own window still has it.
- **Cursor:** the session's cursor images become a `GdkCursor` on the viewport. System shapes map to named cursors.
- **Clipboard:** while a session is in a tab, the app owns the clipboard (`GdkClipboard`), and data travels over the host socket. The session keeps its format conversions (`clipformat`) and file transfer; only the Wayland end moves to the app. When the session detaches, it takes the clipboard back.
- **Questions** (credentials, certificate, consent) appear over the manager window, and their tab is marked as needing attention.

#### 5.4 What can't live in a tab: detaching and coming back
- **Full screen, one monitor:** the manager window goes full screen with only that tab and a GTK version of the connection bar. The session stays hosted.
- **Multi-monitor, span, `selectedmonitors`:** the session **detaches**. It creates its own full-screen windows (the M2 code), takes over input and the clipboard, and stops sending frames. The tab shows "Full screen on 2 monitors" and a "Bring back" button. Restore on the session's own bar re-attaches it to the tab.
- **RemoteApp:** never in a tab. Each remote window is the session's own toplevel, as now. The manager lists the session under Active sessions, with its windows.
- **Own window:** "Move to own window" on a tab detaches into the session's windowed mode. The session's bar offers "Return to manager".
- **The app going away:** the session detaches into its own window (section 1).
- **Implementation:** the session gets an output mode that can change while connected (`Hosted` ↔ `Windows`). It always connects to Wayland, but in hosted mode it creates no surface. Moving between modes resends the monitor layout through DISPLAYCONTROL, as hotplug does now.

### 6. Order of work
Each step lands in small commits with tests, docs and live cases. Every step gives users something on its own.

| Step | What | Done when |
|---|---|---|
| P1 | Settings catalog (§2): table, completeness test, `rustytsc ...` keys, `--list-devices`, pickers, search, catalog-driven dialog and session CLI | every key editable in the dialog; the completeness test passes; docs' option table generated |
| P2 | Single instance (§1) and an app shell that can have several windows | a second start hands over its file; live case (built 2026-12-09, U7) |
| P3 | `crates/directory` (§3): format, slots, keyring, password, inheritance, import and export, `--connect`/`--list` | unit tests incl. tamper, wrong password, migration and concurrent change (built 2026-12-09, U9) |
| P4 | Manager window (§4): tree, editor with inheritance, Active sessions; connections open in their own windows | manage and connect from the tree; live cases (done 2026-12-09, 0.71.0, U10; then the dialog-first manager and share buttons, 0.71.1, U11; password-protected export and merging import, 0.71.2, U12) |
| P5 | `hostproto` and hosted sessions (§5.1–5.3), shared-memory path first, then tabs | two tabs connected, input and clipboard right; live cases; WSLg (done 2026-12-17, 0.82.0, U14 to U18) |
| P6 | Detach and attach (§5.4), the app-loss fallback, crash isolation | full screen and multi-monitor round trips; crash case passes (done 2026-12-17, 0.82.0, U15, U16, U21, U22) |
| P7 | dmabuf path, relative mouse in a tab (tab thumbnails dropped 2026-12-18) | measured on bare metal (see testing) (done 2026-12-26, live on GNOME with an NVIDIA GPU) |
| then | CI, Flatpak, deb, rpm (as already planned), now including the new crates | CI green on every push; the .deb and .rpm installed and run in CI (built 2026-12-18; since 2027-01-02 the tests run on the maintainer's computer, `scripts/check.sh`) |

### 7. Testing and debugging strategy
Cheapest layer first. Every live finding becomes a unit test, a recorded replay or a live case.

1. **Unit tests (no display):**
   - **Catalog:** completeness against `KNOWN_KEYS`, FreeRDP's `file.c` and `cli.rs`; defaults; every value round-trips through `.rdp`; every key has a trust class; generated usage text matches.
   - **Directory:** crypto round-trip, known-answer vectors, tampered header, body, slot or version, truncated file, wrong password, adding and removing slots, atomic save and backups, on-disk change detection, format migration.
   - **Inheritance:** resolution, moves, credentials, the root; property tests over random trees.
   - **Tree operations:** no cycles, ordering.
   - **hostproto:** every message round-trips, malformed input and size limits, descriptor passing over a real socket pair.
   - **Input translation:** keycodes, scroll to value120, coordinates under fractional scale.
   - **Single instance:** argument forwarding (parsing only).
2. **Session ↔ host without GTK:** a test host in Rust drives `rustytsc-session --host-fd`. It checks buffer pools, damage, release pacing, detach and attach, and the session refusing a malformed host. **A local RDP server for these tests** (checked in P5, 2026-12-17: it works): `scripts/test-server.sh` builds FreeRDP's `server/Sample` from the vendored tree and runs `hostprobe` against it, so sign-in, pictures, a size change and the pointer are tested end to end with no Windows host. The Sample server has no GFX and no NLA (TLS, RemoteFX or NSCodec surface bits), so H.264 and NLA stayed with the live cases until our own test server, rt-server, had both (2026-12-20).
3. **Recorded replay:** `--debug=host` records the host-socket stream to a file. A small tool plays it back into the viewport widget with no server. Viewport bugs (damage, cursor, scaling) get fixed from a recording.
4. **GTK under a headless compositor** (`weston --backend=headless`) in CI and WSL: the app gets a test socket like the session's test panel (`panelproto`), so a test can drive the dialog, tree and tabs and read their state. No screenshots needed.
5. **Live cases** (cases.toml, LIVE-TESTS.md, LIVE-TEST-GROUPS.md):
   - every new page's settings reach the server (a sample per page);
   - directory: create, password on and off, keyring missing, wrong password;
   - single instance;
   - two tabs with input going to the right one;
   - clipboard both ways in a tab; relative mouse in a tab; fractional scale in a tab;
   - full screen in a tab; multi-monitor detach and back; RemoteApp from the manager;
   - a session killed with `--test-drop`/a test crash switch while the other tab keeps working;
   - closing the manager with tabs open; the app killed while tabs are open (sessions detach).
6. **Performance gate for tabs:** the statistics overlay gains the host path (copy or zero-copy, frames sent, presented and dropped, time from frame to present). On bare metal at 1440p, a tab must keep the same frame rate as the session's own window and add at most one frame of latency on the dmabuf path. WSLg numbers are recorded, not gated.

### 8. Risks
- **WSLg** uses shared memory. It is correct but costs a read-back per damaged rectangle; measured in P5 (2026-12-17: 60 frames a second at 1080p, 33 to 50 at 2560x1360). Checked 2026-12-17 for a dmabuf path: Mesa's EGL on WSLg has no `EGL_MESA_image_dma_buf_export`, so the session can't export its picture; it does list `EGL_EXT_image_dma_buf_import` (with modifiers). The only dmabufs to import are vgem's (`/dev/dri` is the `faux` vgem device, system memory; no `/dev/udmabuf`), while the GPU sits behind `/dev/dxg`. Spike the same day (a script outside the product: vgem dumb buffer, PRIME export, `eglCreateImage` with `EGL_LINUX_DMA_BUF_EXT` on D3D12): `eglQueryDmaBufFormatsEXT` lists no format at all, and every import (AR24, XR24, AB24, XB24, with or without a linear modifier) fails with `EGL_BAD_PARAMETER`. The extension comes from Mesa's EGL front end; the D3D12 driver takes no dmabuf, so neither the session nor the app (GTK draws with the same driver) can share one. Only llvmpipe imports it. So on WSLg the read-back stays: for reference, one 2560x1360 frame drawn and read back in the spike took 4.6 ms when idle (2.9 ms at 1920x1034).
- **GTK 4.14** (Ubuntu 24.04) lacks partial memory-texture updates, hence the `GtkGLArea` upload path.
- **Pointer lock on GTK's surface** goes through raw protocol on GTK's connection. If a compositor or GTK version fights it, the fallback is to detach.
- **Keyboard capture versus GTK's own shortcuts:** needs care and live cases on GNOME and KDE.
- **Moving the clipboard owner** between app and session at detach and attach: covered by live cases.
- **A local RDP test server:** the Sample server works (2026-12-17) but has no GFX, so since 2026-12-20 our own, rt-server (`tests/testserver`), has it, with software H.264 and NLA.
- **One more crate** (`argon2`), unless scrypt is preferred.

## Versions
**Semantic versioning, from 1.0.0** (released 2026-12-21, the first release): `MAJOR.MINOR.PATCH`.
- **Patch** (1.0.1, 1.0.2, ...): a merge that fixes or tidies without changing what rustytsc does for the user: bug fixes, optimizations, dependencies.
- **Minor** (1.1.0, 1.2.0, ...): a merge that adds something: a feature, a setting, a protocol, a new package.
- **Major** (2.0.0): a change that breaks what users have: a command-line option, a setting or a file format older versions wrote that no longer works as before.
- **The oldest Rust** (`rust-version` in `Cargo.toml`) is the one the newest Ubuntu LTS ships: 1.93 with 26.04. It is raised when the next LTS is out, and what stood in for something newer goes then.
- **Releases:** a release is a `vX.Y.Z` tag on main, made when the maintainer asks; CI publishes the packages main's run on that commit built, and nothing if that run didn't pass. The tests ran on the maintainer's computer before the merge (`scripts/check.sh`); GitHub trusts that. Merges in between get no tag.
- **Which merges raise it** (the user, 2027-01-02): each one that changes code, in `Cargo.toml` and with a `<release>` in the metainfo. One that changes only docs or metadata doesn't.
- **Pre-releases:** a tag whose message's first line says "pre-release" is published for others to try: GitHub doesn't show it as the latest, and the package repositories stay as they are. Found good, the same packages become the release (`.github/workflows/ci.yml`, "release", says how); found wanting, the fix is the next version.

Since 1.0.0: 1.0.1 (the docs on releases and supported versions; CI no longer marks a release as a beta; not tagged), 1.0.2 (the crash after a tooltip closed under the pointer, dialogs hidden behind the manager, the reviews' live checks; released), 1.0.3 (a tag releases the packages main's run tested; not tagged), 1.0.4 (CodeQL on every push; not tagged), 1.0.5 (a release also needs CodeQL passed; not tagged), 1.0.6 (RDP as the first protocol module, PROTOCOLS-PLAN.md's V1: nothing changes for the user; not tagged), 1.0.7 (the smoke tests side by side, from one list, `scripts/smoke.sh`: CI's run takes a third of the time; not tagged), 1.0.8 (our own RFB client crate, `crates/rfb`, PROTOCOLS-PLAN.md's V2: built and tested, not used by the app until V3; nothing changes for the user; not tagged), 1.1.0 (VNC sessions, PROTOCOLS-PLAN.md's V3: `rustytsc-session /v:vnc://host:port` or a file with `rustytsc protocol:s:vnc` connects to a VNC server, in the same windows, tabs and full screen as RDP; the dialog and the manager have no VNC rows yet, which is V4; not tagged), 1.1.1 (three tests of the RFB crate raced their own test server, which failed 1.1.0's run of CI; nothing changes for the user; not tagged), 1.2.0 (VNC connections in the app, PROTOCOLS-PLAN.md's V4: the dialog's "Protocol" row and VNC's own rows, `.rustytsc` files, a protocol for each connection of the directory, imports from VNC viewers' `.vnc` files and Remmina profiles, `rustytsc vnc://host`, which asks first, and VNC sessions in the app's tabs and windows; a group's saved account is for its own protocol's connections; not tagged), 1.2.1 (PROTOCOLS-PLAN.md's V5: VNC's smoke tests in CI as a sixth shard, live cases for VNC servers, the docs; and the dialog with its options taking its fitted size in one step, with Alt+O hiding them again; not tagged), 1.2.2 ("Protocol" in a box of its own left of "Computer" in the dialog, out of the options; not tagged), 1.2.3 (V6's first step: a VNC server's updates as it has them, over ContinuousUpdates and held to what is shown, and the round trip measured with a fence; not tagged), 1.2.4 (V6's second step: a VNC connection's picture quality follows the link, "Automatic" being the default of "Picture quality"; not tagged), 1.2.5 (the dialog's banner for settings from elsewhere no longer drawn over "Protocol" and "Computer"; not tagged), 1.2.6 (`scripts/rfb-servers.sh` no longer waits without a limit for a program it ends; not tagged), 1.2.7 (V6's step 3: a VNC session notices a dead connection and comes back by itself; not tagged), 1.2.8 (a session's password is held in the keyring for its length, for RDP and VNC, and none stays in the session or in FreeRDP's settings; V6's step 4: the forward button and the relative mouse for VNC; not tagged), 1.2.9 (V6's step 5, graphics: a VNC server's JPEG finished on the GPU, H.264 from a VNC server that sends it, and a desktop drawn larger than it is kept sharp, for RDP too; not tagged), 1.2.10 (V6's step 6, sound: a VNC session plays the sound of a QEMU or Proxmox display, through the path RDP's sound takes; not tagged), 1.2.11 (V6's step 7, a QEMU machine's screens: each on a port of its own, shown as one desktop with one pointer in one VNC session; not tagged), 1.2.12 (V6's step 8, its last: `scripts/compare-vnc.sh` measures VNC beside TigerVNC's viewer, remote-viewer and Remmina, and the wiki has the figures; not tagged), 1.2.13 (the comparison's slow link with a fixed JPEG quality put right: level with TigerVNC's viewer at the same quality; not tagged), 1.2.14 (the docs name no service we don't connect to; a Windows Server VM planned for testing the gateway, Kerberos and a feed; not tagged), 1.3.0 (a VNC picture that stands still is made exact: what came as JPEG is asked for again without JPEG, a part at a time, "Make a still picture exact"; `scripts/compare-vnc.sh --still` measures each viewer's picture beside the server's, `scripts/compare-chroma.sh` what guided colour would gain; live case V33; not tagged), 1.4.0 ("Sharper colour in H.264 video", off by default: H.264's halved colours made full size with the brightness as a guide, on the GPU for RDP's AVC420 and VNC's Open H.264, on the processor for VNC without one; `scripts/compare-guided.sh` measures it in real sessions; live case D11; not tagged), 1.5.0 (a third full review's 247 findings, 237 of them fixed: STATUS.md, "Full code review (2026-12-24)"; prompt protocol 3; packages built with thin LTO and one codegen unit, with checksums; live case K14; released, and replaced by 1.5.1 the same day), 1.5.1 (openssl 0.10.83, libc, thiserror 2 and glow 0.18; released, the third release), 1.6.0 (the first checks and fixes on bare metal: tabs' pictures shared on the GPU and relative mouse in tabs, P7; location from the system; the primary monitor asked of GNOME or of the user; GNOME's maximize and tiling on RemoteApp windows: STATUS.md, "On bare metal"; host protocol 11; not tagged), 1.6.1 (H.264 drawn from the decoder's memory, NVDEC's and VA-API's; the picture back after a decoder fails; KDE Plasma's primary monitor and icons; GTK before 4.16 chooses its own renderer, which put CI right; released, the fourth release), 1.6.2 (VNC takes a fifth of the processor time for a film on a fast link: zlib-rs, and pictures without zlib where the link has the room; Rust 1.93 is the oldest; released, the fifth release), 1.6.3 (a fourth full review's 58 findings, all fixed, and what a second round found in the fixes: STATUS.md, "Full code review (2026-12-26)"; host protocol 12, prompt protocol 5; live cases A36, K16, K17 and U30; released, the sixth release), 1.6.4 (the monitor's scale, sharp tabs at a fractional one, full screen from the manager where it is set, less memory, GTK's crates raised, far fewer live tests; released, the seventh release), 1.7.0 (an open connection saved to the directory; `.deb`s for Ubuntu 26.04 and Debian 13, and apt and dnf repositories beside the Flatpak's: PACKAGES-PLAN.md; the eighth release), 1.8.0 (the AppImage: PACKAGES-PLAN.md, step 3; the ninth release), 1.8.1 (FreeRDP's paths fixed ones, not the build folder's, and what Arch needed: PACKAGES-PLAN.md, step 4; the tenth release), 1.8.2 (screenshots in the metainfo, Arch's recipe attached to each release; the eleventh release), 1.8.3 (the Flatpak no longer writes a running session's password to disk; the twelfth release), 1.8.4 (Office's windows as RemoteApp: no black bands, sizes from the desktop taken, restored at their own size; a pre-release, to be tried), 1.8.5 (RemoteApp's menus stay on the screen, and Windows hears the pointer leave a program's windows; #53 and #55: a click lands on the window it brings up, and dialogs stay above theirs; a pre-release as well), 1.8.6 (#56: clicks and the keyboard stay with a dialog that has to be answered first; what a review of 1.8.4 to 1.8.6 found; the thirteenth release), 1.9.0 (each RemoteApp window drawn at its screen's own scale; drags and resizes on KDE put right; the RAVU filter gone; the fourteenth release), 1.10.0 (several RemoteApp programs in one session, `rustytsc --wait`; the fifteenth release), 1.10.1 (Word's Find and Replace out of the way of clicks and at its size; a refused reconnect goes on as a new connection; FreeRDP 3.35.1; the sixteenth release), 1.10.2 (Dependabot's updates: a newer Wayland toolkit, with a wheel's parts of a notch and the compositor's own key repeat; the seventeenth release), 1.11.0 (SPICE, and SSH tunnels for VNC and SPICE; the eighteenth release), 1.12.0 (#67, and Scarpy19's #68 and #70 to #73: a restart waited for, a sign-in where the domain can't be reached, local text, RemoteApp's choices; what a review of them found; host protocol 14, prompt protocol 7; the nineteenth release), 1.12.1 (#79 and #80: a window of the app at the size asked for beside a small monitor, and back into a session left open; the twentieth release), 1.13.0 (RDP through an SSH tunnel, rdp:// addresses and links, `/v:`'s protocol by its port; the twenty-first release), 1.14.0 (Kerberos through the SSH tunnel; the twenty-second release), 1.14.1 (a sign-in through a gateway that stalled now and then; the twenty-third release), 1.14.2 (Alt and a letter in a tab; the twenty-fourth release), 1.15.0 (the consoles of Proxmox VE's machines over VNC; HEVC through the graphics pipeline, off at first; prompt protocol 8; the twenty-fifth release), 1.16.0 (a paste of files goes on when something else is copied, by the clipboard's locks; fewer dependencies; settings that do nothing say so; host protocol 15; not tagged), 1.16.1 (HEVC agreed on by a capability set of our own alone, and none of Microsoft's versions offered; not tagged), 1.16.2 (HEVC from NVIDIA's cards stays on the GPU at every size; not tagged).

Before 1.0.0 the minor version was the share of the plan done (0.64.0 meant about 64 %); that ended with 1.0.0, and the tags and pre-releases from then were removed.

### What is left
| Part | What is left |
|---|---|
| M3 Acceleration | zero-copy H.264 by VA-API checked against Windows (built, and live with NVDEC, in 1.6.1) |
| M4 Redirection | smart cards, serial ports, touch and pen; G6 on a host that allows location (sent to Windows 2026-12-26, its use not seen) |
| M5 Enterprise | RD Gateway checked with a real one, Kerberos/KDC proxy, smart card logon, Entra ID |
| P7 dmabuf, relative mouse in tabs | other GPUs than NVIDIA's; `scripts/compare-tab.sh` again on GNOME |
| CI and packages | the AUR, once it takes new accounts; the AppImage on more desktops and GPUs |

M0 to M3 and P1 to P7 are done, and so are VNC (1.1.0) and SPICE (1.11.0): [PROTOCOLS-PLAN.md](PROTOCOLS-PLAN.md).

### After 1.5.0: what FreeRDP 3.35 brings
Three features of FreeRDP 3.34 and 3.35 (planned 2026-12-24), in this order. 1.5.0 has none of them on: each changes how a session behaves and is tested on its own first.

1. **Keyboard and mouse over UDP** (MS-RDPECI, the core input channel; Windows 11 and Windows Server 2022, 23H2 and later). Input leaves the main TCP connection for a dynamic channel, which can move to the UDP tunnel, so a lost packet should hold up typing less.
   - *Work:* build `CHANNEL_RDPECI` and `_CLIENT` (off in `crates/freerdp-sys/build.rs`); load the channel only when asked (FreeRDP loads it with UDP by itself); an option, off at first, in the catalog, the dialog and the wiki; the statistics say which way the input goes (`freerdp_input_has_channel`).
   - *Tests:* the test server opens the channel and logs the input it gets there; input-smoke runs over both ways, with the channel closed in the middle of a session (no key lost, none left held); a live case on Windows 11.
   - *Decides the default:* the time from key to picture with 1 to 3 % of packets lost, both ways, against the same Windows computer. On by default only if it is better there and no worse on a clean link.
2. **UDP through an RD Gateway** (MS-TSGU's UDP side channel). In the build since 1.5.0 behind "UDP transport" (`rustytsc gateway udp`), which did nothing before; off by default because no gateway has been there to test it.
   - *Needs:* the Windows Server VM (STATUS, "Left to do"), and the gateway over TCP checked first.
   - *Tests:* live cases with the gateway's UDP port open, blocked, and lost in the middle of a session; each must go on over TCP. No gateway in the smoke tests.
   - *Decides the default:* on, as mstsc has it, once those pass.
3. **FreeRDP's own mouse cursor channel** (MS-RDPEMSC) in place of ours (`crates/freerdp/src/mousecursor.rs`, 357 lines). Nothing to see for the user, less code to keep.
   - *Work:* compare the two first: large cursors, the cache, what is refused from a server, hidden cursors. Change over only if FreeRDP's does all of it; what it lacks goes upstream or ours stays.
   - *Tests:* the cursor checks there are, unchanged, against both.

Left out: AV2 video (experimental in FreeRDP; HEVC was left out too until 2026-12-31), and the relay for a screen reader (RDAccess), which needs an add-on on the remote computer and a side here that speaks: a project of its own.

### History before 1.0.0
Checked 2026-12-19 on GNOME 51 (a VMware VM with 3D): shortcut capture (M2, live case E5), fractional scaling at 125 % (M2, B9) and relative mouse in a window (M3, E6); done the same day: PipeWire output (M4, 0.86.7) and the mouse cursor channel (0.86.8). Their rows' shares wait for the next recount. Recounted 2026-12-17 at P6's end: 82.7 %; then 83.1 % once the user took P5's last live checks (U19, U20) off its list, the version catching up at the next tag; 86.1 % on 2026-12-18 with CI and the packages built (75 % of their row). Set 2026-12-09: **0.64.0**, tagged `v0.64.0`. P4 done 2026-12-09: **0.71.0**, tagged `v0.71.0`. Patch merges since: 0.71.1 (the dialog first, Connections… for the manager, share buttons), 0.71.2 (export and import with a password), 0.71.3 (P5 so far: sessions in tabs and in windows of the app, the memory pass, review fixes #12 to #15), 0.71.4 (three unused dependencies gone, png and toml updated), 0.71.5 (classic drawing at full speed, tabs with two read-backs in flight, the test panel in tabs, timings in the perf line), 0.71.6 (the docs as the code is: README brought up to date, finished STATUS and PLAN parts archived, the dmabuf spike on WSLg), 0.71.7 (the milestone table says what is left). P6 done 2026-12-17: **0.82.0**, tagged `v0.82.0` (P5's questions over the window, shortcuts in tabs and windows, two tabs at once, the local test server with 43 live cases on it, P6's live cases). Patch merges since: 0.82.1 (closing the manager with tabs open asks first, U23), 0.82.2 (the app's preferences and minimizing to the notification area, U24). CI and packages built 2026-12-18: **0.86.0**, tagged `v0.86.0`, the first GitHub release, with the .deb, .rpm and Flatpak. Patch merges since: 0.86.1 (the manager's New Connection Dialog always opens a dialog, #20; a directory that isn't open gets a page to open it, #21; the share text in the new description's words), 0.86.2 (the wiki's connection option pages, with their tables from the catalog, and its pictures), 0.86.3 (rustytsc's own signed Flatpak repository on GitHub Pages; the Flatpak on GNOME 51), 0.86.4 (the option pages show their settings with libadwaita 1.9; the capability probe finds Flatpak's desktop entry), 0.86.5 (statistics and the test panel on Ctrl+Alt+Shift+F12 and F11, clear of Linux's terminal switching; the live runner's fix for the certificate question), 0.86.6 (tabs and windows of the app at a fractional scale; the cursor's size in full screen on several monitors), 0.86.7 (remote sound through PipeWire's own API, a jitter buffer that adapts to the network and catches up by whole pitch periods, a Sound delay setting); 0.86.8 (the file's audio quality mode reaches the server, and the mouse cursor channel, MS-RDPEMSC); 0.86.9 (maximized RemoteApp windows fit inside the desktop's bars); 0.86.10 (files copied on the remote paste in the Flatpak, copied first, with a progress notice); 0.86.11 (the full code review's fixes, live cases as smoke tests: SMOKE-PLAN.md's phases 1 to 4, and Suppress Output with slow frame acknowledgements while the picture isn't on screen); 0.86.12 (the plan for VNC and SPICE after 1.0, [PROTOCOLS-PLAN.md](PROTOCOLS-PLAN.md): protocol modules, one interface for every protocol); 0.86.13 (the review's 95 low findings: crashes, races and hangs, security, bugs, gaps and optimizations; CI only on merges to main and release tags); 0.86.14 (the smoke tests' eleven issues, #22 to #32: sway's scale, odd widths 1:1, ending by signal and Disconnect, sound ends, AVC444 with H.264 off, pasted file lists); 0.86.15 (CI's smoke checks fixed: tabs' Drawn messages, D6's pacing and queues, the saved-credentials cases off the Sample server); 0.86.16 (a monitor's full-screen window keeps its size on a scale event: 0.86.14's regression on several outputs); 0.86.17 (`--debug=audio`'s capture written off PipeWire's real-time callback: sound-smoke's G3 gap); 0.86.18 (sound-smoke's G1 wants a played delay of 50 ms, not 100: the buffer comes down on a steady feed); 0.86.19 (the second full code review's 110 findings, [REVIEW-2026-12-20.md](archive/REVIEW-2026-12-20.md): a directory from someone else restricted whatever its keys' spacing, consent, the directory's passwords and backups, the clipboard, H.264's fallback, lock keys in tabs, RemoteApp; Trust These Settings…; printers and gateway sign-in by default as mstsc); 0.86.20 (the smoke checks follow 0.86.19's changes: the session window's frame, the consent file's scopes, Save As and imports of files from elsewhere, the keyring tried first on import); 0.86.21 (U1's live case within livetest's 100-character lines); 0.86.22 (the dialog's banner for settings from a file rustytsc didn't save, with its Trust… button; U26 passed live). Then **1.0.0** (2026-12-21), the first release.

## Milestones
- **M0 — Foundation:** workspace, vendored FreeRDP build in WSL2, `freerdp-sys` bindgen, `rdpfile` with a test corpus of real-world .rdp files (UTF-16 with BOM, signed, RemoteApp, gateway), and `layout` with its unit tests.
- **M1 — First pixels:** single window (xdg_toplevel), NLA connection, Stage A rendering, keyboard and mouse, text clipboard, cert prompt, CLI `/v:`.
- **M2 — mstsc fullscreen:** per-output fullscreen surfaces, multimon/span/selectedmonitors, HiDPI and fractional scaling, hotplug through DISPLAYCONTROL, shortcut inhibit, connection bar with a debug statistics overlay, `/l`.
- **M3 — Acceleration:** Stage B with VA-API zero-copy AVC444, GPU compositing, frame pacing and latency tuning, relative mouse.
- **M4 — Redirection:** PipeWire audio in and out (own rdpsnd device with jitter buffer and drift correction, fixing issue #1), rich clipboard and files, drives, printers, smartcard, USB, cameras, touch and pen.
- **M5 — Enterprise:** RD Gateway, Kerberos/KDC proxy, AAD, RemoteApp, signed .rdp, libsecret, auto-reconnect.
- **M6 — App and packaging:** GTK4 dialog matching mstsc's tabs (General/Display/Local Resources/Experience/Advanced), Save As .rdp, Flatpak (the main target, since it bundles FreeRDP) plus deb/rpm, CI. Licensing for releases: bundle an LGPL-only FFmpeg (no `--enable-gpl`; we only decode), keep LGPL libraries dynamically linked, and ship a third-party notices file (FreeRDP/OpenSSL Apache NOTICEs, `cargo-about` output for Rust crates, LGPL texts plus source for bundled libraries).

## Verification
- Unit tests: `cargo test` for `rdpfile` (parse, round-trip byte equality, signature checks) and `layout` (mixed scales, gaps, negative coordinates, portrait outputs, selectedmonitors subsets).
- Multi-monitor without hardware: headless sway (`WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=3`, per-output scale and mode set with swaymsg) inside WSL2 or CI. Assert that the client creates one fullscreen surface per output and sends the expected monitor PDU (logged through FreeRDP's WLog). Check rendering by comparing screenshots from `grim`.
- Target servers: a Hyper-V Windows 11/Server 2022 VM (with GFX/AVC444 enabled through group policy) and an RD Gateway lab. gnome-remote-desktop and xrdp add interop coverage.
- Bare-metal pass (each milestone from M2 on): real 2–3 monitor setups on GNOME/Mutter, KDE/KWin and sway, Intel and AMD VA-API. Measure input-to-photon latency and CPU use against xfreerdp and mstsc on the same host. So far: GNOME with four monitors and an NVIDIA GPU (since 2026-12-25; STATUS, "On bare metal"). Left: KDE, sway on a real screen, VA-API, and the comparison with other clients.
