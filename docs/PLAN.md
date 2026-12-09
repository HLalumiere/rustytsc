# rustytsc — Wayland-native RDP client with full mstsc parity

## Context
Linux RDP clients (xfreerdp, sdl-freerdp, Remmina, GNOME Connections) don't match mstsc.exe on the things power users depend on. They have no true multi-monitor fullscreen on Wayland (one fullscreen surface per output, monitor layout sent to the server). They render mostly on the CPU. And their .rdp file support is partial. The goal is a client that opens any standard `.rdp` file, spans or selects monitors like `/multimon` and `/span`, renders on the GPU with low latency, and supports every RDP feature that can work on Linux.

Decisions already made:
- **Protocol:** FreeRDP 3 (libfreerdp3/libwinpr3) used as a library.
- **Client language:** Rust. Session windows use raw `wayland-client` plus EGL/GLES. GTK4/libadwaita is used only for the connection dialog.
- **Dev environment:** WSL2 (WSLg) for building and basic runs. Real multi-monitor and GPU checks happen on bare-metal Linux later.

## Architecture

### Process model (same as mstsc)
- `rustytsc` launcher: parses the command line, shows the GTK4 dialog, then starts one **session process per connection**. A crash in one session doesn't affect the others, and each session gets its own clean `wl_display`.
- `rustytsc-session`: connects, renders and handles input. It talks to the launcher over a small IPC socket for credential and cert prompts. The prompts appear in GTK, but the session itself has no GTK dependency. Started alone, it asks in the terminal instead. (Built 2026-12-08: crate `promptproto`; the launcher hands each session one end of a socket pair as `--prompt-fd=N`, the lowest descriptor free in the launcher, so descriptors the launcher itself was handed pass through to the session.)

### Cargo workspace layout
```
crates/
  freerdp-sys/    bindgen over freerdp3 + winpr3 + freerdp-client3; build.rs builds the vendored FreeRDP (git submodule, pinned 3.33.1) via the cmake crate with chosen CHANNEL_*/WITH_* flags, or links the system's (--features system)
  freerdp/        safe wrapper: instance lifecycle, settings from .rdp files, callback trampolines, the GPU graphics pipeline's channel side, our rdpsnd device, RAIL, location, device translation (drives, cameras, USB)
  rdpfile/        .rdp parser/writer (UTF-16LE/UTF-8, BOM, every known key, round-trips unknown keys, trust rules, signed .rdp verification)
  layout/         Wayland outputs → RDP monitor array (pure logic, heavily unit-tested)
  media/          H.264 (AVC420/AVC444) decoding through libavcodec: NVDEC, VA-API, software
  audio/          playback: jitter buffer, drift correction, PulseAudio output
  session/        the rustytsc-session binary: Wayland windows and input, clipboard, cursors, EGL/GLES rendering, connection bar and overlay, RemoteApp windows, prompts, keyring, CLI
  livetest/       live test generator, runner and sanitiser
  panelproto/     messages between the live test runner and the session's test panel
  promptproto/    messages between the launcher and a session it started (prompts and status, one line each over a socket passed as --prompt-fd)
  launcher/       the rustytsc binary: GTK4 + libadwaita connection dialog with mstsc's tabs (built from a settings table that edits the .rdp file in place), Default.rdp, recent computers, files it saved (trusted), one session process per connection with its prompts as dialogs
```

### Multi-monitor fullscreen
1. Enumerate `wl_output` using `xdg-output` (logical position and size), `wl_output` mode (physical pixels), and the scale. `layout` builds the RDP monitor list (TS_MONITOR_DEF plus MONITOR_ATTRIBUTES: physical size in mm, orientation, desktop and device scale factors). Primary goes at (0,0). Gaps and overlaps that fractional scaling creates are normalized into a contiguous layout in physical-pixel space.
2. Honor the `.rdp` keys `use multimon`, `selectedmonitors`, `span monitors`, `screen mode id`, `desktopwidth/height`, `smart sizing`, `dynamic resolution` and `desktopscalefactor`.
3. Create one `xdg_toplevel` per selected output and call `set_fullscreen(output)` on it. All of them share one EGL context. Each surface shows its sub-rect of the remote desktop. With GFX, the surfaces are mapped through `MapSurfaceToOutput`/`ScaledOutput`. `wp_viewporter` and `wp_fractional_scale_v1` give pixel-exact output. Surface size is never resampled unless smart sizing is on.
4. Input coordinates are translated as surface-local plus monitor origin, giving desktop coordinates. The compositor moves the pointer across outputs, and enter/leave events track which surface has it.
5. Output hotplug or mode change triggers a new layout, sent over the DISPLAYCONTROL channel (dynamic, no reconnect). If the server lacks DISPLAYCONTROL, the client reconnects.
6. The connection bar (pin, minimize, restore, close, connection quality, statistics) is a `wl_subsurface` overlay on the primary output, drawn with Cairo + Pango (cairo-rs/pango crates; the same system libraries GTK4 uses, so desktop fonts and full text shaping) into an shm buffer on that subsurface. Its **statistics** button toggles a debug overlay showing: negotiated codec (AVC444/AVC420/Progressive/Planar/...) and color format, decode path (VA-API zero-copy, FFmpeg software, CPU), renderer (EGL/GLES with GL vendor and renderer, or shm), frame rate (server frames received and frames presented), incoming bitrate and bytes per frame, round-trip time and bandwidth from network autodetect, frame-acknowledge queue depth and dropped frames, desktop size, monitor layout and scale, and active channels (clipboard, audio, drives, ...). Hotkey: Ctrl+Alt+F12 (configurable). Counters are kept cheaply in the session at all times; the overlay only reads them once per second.

### Rendering pipeline (two stages)
- **Stage A (correctness first):** FreeRDP GDI plus the GFX pipeline (`gdi_graphics_pipeline_init`) decodes every codec (Planar, ClearCodec, Progressive/RemoteFX, AVC via FFmpeg/OpenH264) into the GDI primary buffer. On `EndPaint`/`UpdateSurfaces`, only the damaged rects go to GL textures (PBO uploads), then each output is presented.
- **Stage B (accelerated):** hook `RdpgfxClientContext` surface commands. AVC420/AVC444 go to `media` (VA-API, then dmabuf, then `EGL_EXT_image_dma_buf_import`). The YUV444 recombination for AVC444 happens in a shader. Other codecs keep using CPU decode into per-surface textures. Surfaces are composited on the GPU using GFX surface-to-output mappings. Frame pacing uses `wl_surface.frame` and `wp_presentation`, with RDPGFX FrameAcknowledge queue depth tuned for latency. The fallback chain is VA-API, then FFmpeg software, then OpenH264.
- **Stage B design (M3, from the profile in docs/STATUS.md):** our own `RdpgfxClientContext` callbacks replace `gdi_graphics_pipeline_init` when EGL works. GDI stays for shm and for sessions without GFX.
  - The channel thread validates each PDU, decodes CPU codecs with FreeRDP's codec APIs into staging buffers, and batches `Op`s per frame. The ops are Reset, Create, Delete, Map, Upload, UploadYuv, Alpha, Fill, Copy, ToCache, FromCache and Evict.
  - The main thread runs each batch on GL. Surfaces and cache slots are textures, and mapped surfaces are composited into one desktop-sized texture that every window draws through its view.
  - There is one EGL context, made current on each window's surface in turn.
  - Phases:
    1. The pipeline itself, with CPU codecs (H.264 still through FreeRDP to BGRA).
    2. Our own libavcodec decode (`crates/media`): the AVC444 combine runs on the CPU with `YUV420CombineToYUV444`, and YUV to RGB runs in a shader with FreeRDP's integer formula.
    3. FFmpeg hwaccel decode (NVDEC/CUDA, VA-API), downloaded as NV12.
    4. Frame pacing: acks after presentation.
    5. Bare-metal VA-API zero-copy through dmabuf ([issue #2](https://github.com/HLalumiere/rustytsc/issues/2)).
- **Codecs are the server's choice.** The only video codecs in the public MS-RDPEGFX spec are H.264 (AVC420/AVC444), and both FreeRDP and Windows servers negotiate those. HEVC (and possibly AV1 later) appears only in Azure Virtual Desktop GPU hosts with Microsoft's own clients, and FreeRDP doesn't implement it. So `media` gets a codec-agnostic API: VA-API decodes into dmabuf, and the renderer takes NV12/P010 surfaces. When a documented HEVC or AV1 codec ID ships in the spec or in FreeRDP, adding it is a decoder-profile change, not a redesign. (Checked in FreeRDP 3.33.1: `WITH_GFX_AV1` exists, but it's a FreeRDP-only extension negotiated through a custom capability version that Windows servers don't send, and `WITH_GFX_AZURE` only adds undocumented capability versions. Both stay off.)
- Pointer: server cursor bitmaps become `wl_surface` cursors (scaled per output). `wp_cursor_shape_v1` is used for system cursors.

### Input
- Keyboard: `wl_keyboard` evdev keycodes map to RDP scancodes (FreeRDP's evdev table). Lock keys are synced. Unicode input mode is the IME fallback. `keyboardhook` uses `zwp_keyboard_shortcuts_inhibit_v1` so Win, Alt+Tab and similar keys go to the remote session. Ctrl+Alt+Home releases the grab, as in mstsc.
- Mouse: absolute positions, high-res wheel (`axis_value120`), horizontal wheel, extended buttons. The relative mouse extension uses `zwp_relative_pointer_v1` and `zwp_pointer_constraints_v1`.
- Touch and pen: `wl_touch` and `zwp_tablet_v2` feed RDPEI (multitouch and pen, with pressure and tilt).

### Audio playback (M4; fixes issue #1, crackling)
Until M4, playback is FreeRDP's `rdpsnd` with its PulseAudio backend at the default 100 ms buffer and every format offered. On WSLg that audio also goes back to Windows over WSLg's own RDP link. Playback crackles ([issue #1](https://github.com/HLalumiere/rustytsc/issues/1)). M4 replaces the backend with our own:
1. **Diagnose first** (done 2026-11-30, docs/STATUS.md "M4 audio diagnosis"). Logged sessions (`WLOG_FILTER=com.freerdp.channels.rdpsnd.*:DEBUG`; the wildcard must be a whole segment) showed the crackle and A/V desync gone since Stage B; only a rare faint skip remained, which FreeRDP cannot log.
2. **Our own rdpsnd device** (done): `crates/freerdp/src/audio.rs` puts an add-in provider in front of FreeRDP's static table, so `rdpsnd` with `sys:rustytsc` (static and dynamic) loads our device. FreeRDP still negotiates formats and decodes them (AAC and others) to 16-bit PCM; the device hands that to the handler's `AudioOutput`. The `audio` crate plays it through libpulse-simple: WSLg has only a PulseAudio server, and PipeWire desktops serve the same API through pipewire-pulse. A native PipeWire backend is optional later. `--audio-backend=freerdp` restores FreeRDP's backend.
3. **Jitter buffer** (done, `crates/audio/src/buffer.rs`): blocks are queued by the server's `wTimeStamp`, with a target fill level (default 150 ms, `--audio-latency=<ms>` to tune). Playback starts only once the buffer reaches the target.
4. **Drift correction** (done; Catmull-Rom interpolation at the fractional read position): the fill level is measured against the target, and the resampling ratio is nudged by up to ±0.5% (inaudible), so the buffer neither runs dry nor grows during long sessions. Dropping or repeating samples is not used.
5. **Underruns** (done; counted only when audio resumes within a second of running dry and the server didn't close the stream, so the end of a sound isn't one; sounds shorter than the target start after a target's worth of quiet): when the buffer runs dry, play silence with a short fade instead of pops, then refill to the target before resuming. Underruns are counted.
6. **Wave Confirm** (done: the device returns buffer fill plus PulseAudio latency, which rdpsnd adds to its confirm timestamp): report the time each block is actually played, so the server's audio/video sync and its bitrate adaptation see real latency.
7. **Formats and quality:** prefer PCM on LAN and Opus/AAC on slow links, following `audioqualitymode` and the connection type. Sample rate conversion uses a proper resampler, never nearest-sample.
8. **Statistics overlay** (done): an audio line with format, buffer fill, drift correction and underruns.

Verification: a 5-minute music clip and system sounds with no audible crackle on WSLg and on bare-metal PipeWire, zero underruns in steady state, and buffer fill stable over a 1-hour session.

### Feature matrix (everything FreeRDP exposes, wired to .rdp keys)
| Area | Implementation |
|---|---|
| Auth | NLA/CredSSP (NTLM, Kerberos via MIT krb5), TLS, RDSTLS, smartcard logon (PC/SC), Entra ID/AAD (`enablerdsaadauth`, browser OAuth flow), restricted admin, Remote Credential Guard (where FreeRDP supports it), auto-reconnect, cert validation UI with a trust store |
| Credentials | Secret Service/libsecret storage, `prompt for credentials`, `username`, `domain` |
| Gateway | RD Gateway over HTTP/WebSocket and RPC; `gatewayhostname`, `gatewayusagemethod`, `gatewaycredentialssource`, separate gateway credentials |
| Graphics | GFX AVC444/AVC420/Progressive, `compression`, `session bpp`, `connection type`/auto-detect, bandwidth autodetect, `disable wallpaper/themes/...` |
| Audio | rdpsnd out and audin in via PipeWire; `audiomode`, `audiocapturemode`, `audioqualitymode` |
| Clipboard | CLIPRDR ↔ `wl_data_device`: text, HTML, RTF, images, files (FreeRDP's FUSE file-contents helper) |
| Devices | drives (`drivestoredirect`, including dynamic drives), printers (CUPS), smartcards, USB (urbdrc/libusb, `usbdevicestoredirect`), serial/parallel ports, cameras (RDPECAM/V4L2, `camerastoredirect`), location |
| RemoteApp | RAIL: each remote window is its own xdg_toplevel with app_id, title and icon; `remoteapplicationprogram/args/cmdline` |
| Session | `/admin` (console), `alternate shell`, `shell working directory`, `loadbalanceinfo`, `kdcproxyname`, `negotiate security layer`, `enablecredsspsupport` |
| Files | signed .rdp (`signature`/`signscope`) verification with publisher prompt, RD Web feed subscription (.wcx/webfeed) later |

**Can't match on Linux (documented, not attempted):** absolute RemoteApp window placement (Wayland compositors own window positions); keyboard shortcut capture on compositors without shortcuts-inhibit; Teams/AV redirection (proprietary). WebAuthn redirection, which this list originally included, is supported: FreeRDP 3.33 ships the `rdpewa` channel (libfido2), and it is enabled in the vendored build.

### .rdp files and CLI compatibility
- `rdpfile` has a full key table (type `s`/`i`/`b`) and keeps unknown keys and their order when round-tripping. Its typed `RdpConfig` is applied to `rdpSettings` through `freerdp`.
- CLI mirrors mstsc: `rustytsc [file.rdp] [/v:host[:port]] [/g:gw] [/admin] [/f] [/w: /h:] [/public] [/span] [/multimon] [/l] [/edit file] [/prompt] [/remoteGuard] [/restrictedAdmin]`. `/l` lists monitors with the IDs `selectedmonitors` uses.
- Desktop integration: `.desktop` file plus the `application/x-rdp` MIME association, so double-clicking a file connects.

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
- Bare-metal pass (each milestone from M2 on): real 2–3 monitor setups on GNOME/Mutter, KDE/KWin and sway, Intel and AMD VA-API. Measure input-to-photon latency and CPU use against xfreerdp and mstsc on the same host.
