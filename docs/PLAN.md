# rustytsc — Wayland-native RDP client with full mstsc parity

## Context
Linux RDP clients (xfreerdp, sdl-freerdp, Remmina, GNOME Connections) don't match mstsc.exe on the things power users depend on. They have no true multi-monitor fullscreen on Wayland (one fullscreen surface per output, monitor layout sent to the server). They render mostly on the CPU. And their .rdp file support is partial. The goal is a client that opens any standard `.rdp` file, spans or selects monitors like `/multimon` and `/span`, renders on the GPU with low latency, and supports every RDP feature that can work on Linux.

Decisions already made:
- **Protocol:** FreeRDP 3 (libfreerdp3/libwinpr3) used as a library.
- **Client language:** Rust. Session windows use raw `wayland-client` plus EGL/GLES. GTK4/libadwaita is used only for the connection dialog.
- **Dev environment:** WSL2 (WSLg) for building and basic runs. Real multi-monitor and GPU checks happen on bare-metal Linux later.

## Architecture

### Process model (same as mstsc)
- `rustytsc` launcher: parses the command line, shows the GTK4 dialog, then starts one **session process per connection**. (Approved 2026-12-08: it becomes one app instance with a connection manager and tabs, each connection still its own process; see "The app" below.) A crash in one session doesn't affect the others, and each session gets its own clean `wl_display`.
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

#### 2.1 One settings catalog, the source of truth
A new module `rdpfile::catalog` (pure Rust, unit-tested) with one entry per setting:

- id; `.rdp` key and type (`s`/`i`/`b`); mstsc's default; allowed values or range
- mstsc command-line switch, if any (`/f`, `/w:`, `/span` ...); GNU option, if any (`--tcp-only` ...)
- page and group in the editor; label; one-line help; "advanced" flag
- **trust class:** how an untrusted file may use it (applied, restricted to the consent answer, or dropped). Replaces the scattered rules in `trust.rs`.
- **inheritable** or per-connection (`full address` and the name are never inherited)
- widget hint: switch, choice, number, text, size, monitor picker, device list, folder list, file

The dialog, the editor, the session's command-line parser, `--check` and the docs are all driven by this one table. The current `launcher::model` is replaced by it.

#### 2.2 What goes in it
1. **Every `.rdp` key mstsc and FreeRDP know.** These are the 99 keys in `rdpfile::keys::KNOWN_KEYS`, plus those FreeRDP's own parser reads that we don't list yet: `connect to console`, `disable ctrl+alt+del`, `enablesuperpan`, `superpanaccelerationfactor`, `enableworkspacereconnect`, `remoteapplicationguid`, `rdgiskdcproxy`, `disableclipboardredirection`, `disableprinterredirection`, plus the Azure Virtual Desktop keys, which get a page of their own or are listed as not supported, each decided.
2. **Every session option with no `.rdp` key** gets a namespaced key, `rustytsc <name>:t:value`, which mstsc ignores and rdpfile round-trips. These are: renderer, decoder, audio backend, audio latency, TCP only, statistics on start, location, accepted certificate fingerprints, window title, debug topics, log level, filter and file.
3. **FreeRDP settings with no `.rdp` key that users need,** each typed and validated, also as `rustytsc ...` keys. Candidates, to be confirmed against FreeRDP 3.33's settings list in step P1:
   - proxy (HTTP or SOCKS, with its own credentials)
   - gateway transport (HTTP, RPC, WebSocket, automatic)
   - TLS minimum version and security level
   - Kerberos realm, KDC and armor
   - keyboard layout, type, subtype and function keys; Unicode input mode
   - client name; time zone redirection
   - UDP and multitransport
   - GFX codec toggles (AVC444, AVC420, Progressive, RemoteFX, small cache)
   - frame acknowledge depth
   - connect, gateway and reconnect timeouts; reconnect interval

   **FreeRDP's raw `/option` lines stay forbidden** (rdpfile already strips them). Every option is a typed catalog entry, so trust rules apply to it.
4. A unit test keeps the table complete. It fails if a key in `KNOWN_KEYS`, in FreeRDP's `file.c` key list or in the session's `cli.rs` has no catalog entry and no recorded reason for leaving it out.

#### 2.3 Easy to configure
- **Pages:** General, Display, Local Resources, Experience, Advanced (as mstsc), plus Gateway, RemoteApp, Security and sign-in, Devices, Network, Performance and codecs, and Diagnostics. Advanced entries are hidden behind a "Show advanced settings" switch.
- **Search across every setting** (by label, help text, `.rdp` key or switch), using libadwaita's preferences search.
- **Every row shows** its help text, the `.rdp` key and command-line switch on hover, a mark when it differs from the default (or from the group above), and a reset button.
- **Real pickers instead of text:**
  - monitors (the session's `/l` layout drawn as rectangles, for `selectedmonitors`);
  - drives (folders and "drives I connect later");
  - USB devices, cameras, audio input and output, smartcard readers and serial ports.

  They are filled by a new `rustytsc-session --list-devices=json`, so libusb, V4L2 and PulseAudio stay out of the GTK process.
- **"Show as .rdp"** opens a read-only view of the effective file, with where each line comes from.
- **The command line:** both binaries take every mstsc switch. `--set "key:t:value"` (already there) reaches any catalog key. The session's usage text and the docs' option table are generated from the catalog.

### 3. The encrypted connections directory

#### 3.1 File format
One file, `$XDG_DATA_HOME/rustytsc/connections.rtd`, written atomically with mode 0600. The last 5 versions are kept as `connections.rtd.1` ... `.5`.

```
magic "RTSCDIR\0" | format version u16 | directory id (16 random bytes)
key slots (1..n), each: type | parameters | wrapped data key (AES-256-GCM, own nonce)
   type 1 keyring:  the wrapping key is 32 random bytes kept in the Secret Service
   type 2 password: the wrapping key is Argon2id(password, salt, m=64 MiB, t=3, p=1)
body: nonce | AES-256-GCM(data key, plaintext, AAD = the whole header)
```

- **One random 256-bit data key** encrypts the body. Each slot wraps that same key (as LUKS does), so adding or removing the password, or moving to another keyring, rewrites only the header.
- **The header is authenticated** as additional data, so a tampered slot or version fails to open instead of silently degrading.
- **The plaintext** is JSON (serde), versioned: a tree of nodes `{id (UUID), parent, order, kind: group|connection, name, icon, colour, notes, settings: {catalog id: value}, credentials: {server, gateway}}`. A setting missing from a node is inherited. Credentials are `{user, domain, password}` or "inherit". The root node holds the directory's defaults.
- **Opening** tries the keyring slot first, then asks for the password. A wrong password, a truncated or tampered file, or an unknown version shows an error and never panics. The previous good version stays on disk.
- **Saving** checks that the file hasn't changed on disk since it was read (hash). If it has, rustytsc offers to reload, keep its own version, or save a copy. This also covers a directory kept in a synced folder.

#### 3.2 Keys, the keyring, and memory
- **The keyring item** is a libsecret entry with schema `io.github.hlalumiere.rustytsc.directory` and the directory id as its attribute. It reuses `keyring.rs`'s run-time loading of libsecret.
- **With no Secret Service** (no keyring daemon), creating a directory requires a password slot, and rustytsc says why.
- **Decrypted data lives only in the app process,** in `Zeroizing` buffers. An optional auto-lock after N idle minutes applies only when a password slot exists (with the keyring alone, locking would be cosmetic).
- **Handing over to a session:**
  - the effective settings, without the password, go in the 0600 runtime `.rdp` file, as now;
  - credentials go over the prompt socket as a new `promptproto` message, `Provide{credentials}`, before the connection starts (wiped buffers as now);
  - nothing secret goes on the command line or in the environment.

  If the server rejects them, the credentials question comes back to the app, and "Remember me" there saves into the directory.
- **Directory connections are trusted,** because the user wrote them. Importing an untrusted `.rdp` file shows the consent dialog once, at import, and the answer is applied to what gets stored.
- **Export** writes the directory, or a group, as a new `.rtd` with a password slot only. **Import** reads `.rtd`, `.rdp` and folders of `.rdp` files. Any connection can be saved as a plain `.rdp` file (without its password).
- **Command line:** `rustytsc --connect "Group/Subgroup/Name"` connects a directory entry (in the manager if it is open), and `--list` prints the tree, without secrets.

#### 3.3 Inheritance
- **The effective value** of a setting is found by walking up the tree: the connection, then its groups, then the directory root, then mstsc's default from the catalog. Credentials resolve the same way, separately for the server and the gateway.
- **The editor shows** each row as "from Production / EU: rdgw.example.com" in grey, or as its own value with a reset button. Moving a connection to another group changes what it inherits, and rustytsc says so after a drag and drop.
- **Resolution is a pure function** (node path → map of settings), heavily unit-tested.

### 4. The manager and the plain dialog

- **The plain dialog** is mstsc's dialog as built, using the catalog. Its menu adds "Save to Directory" and "Open Connection Manager".
- **The manager window** (libadwaita):
  - **Left: the tree.** A `GtkListView` over a `GtkTreeListModel` of groups and connections, as deep as wanted, with a search box that filters by name, host or notes. Drag and drop moves items and reorders them. The context menu offers: connect (in a tab or its own window), full screen, edit, duplicate, new connection or group here, move, export, delete (asks first). Each connection shows its state (connected, reconnecting, detached).
  - **"Active sessions"** is a section above the tree listing every running session, including RemoteApp and detached ones, with focus and disconnect.
  - **Right: an `AdwTabView` with an `AdwTabBar`.** With no tabs, it shows the selected item's details and a quick-connect box. `AdwTabOverview` shows live thumbnails of every tab.
  - **The editor** for a connection or group has the catalog pages with inherit toggles, opened as a pane or a dialog. Groups use the same editor, minus per-connection rows.
- **Closing the manager with sessions running** asks: disconnect them all, move them to their own windows, or cancel.
- **Settings for the app itself** (start mode, where files open, auto-lock, directory password) live in a small preferences dialog, stored in `~/.config/rustytsc/app.toml`.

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
  - `WantRelativePointer`; `Detached` and `Attached`.
- **App → session:**
  - `Size` (device pixels and scale);
  - `Focus` (with the keys held);
  - `Key` (evdev code), `Pointer`, `Button`, `Axis` (value120), `Relative`, `Touch` and `Tablet`;
  - `Release` (buffer index);
  - `ClipOffer`, `ClipRequest` and `ClipData`;
  - `Detach` (full screen on these monitors, own window), `Attach`, `SmartSizing`, `Stats`, `SendKeys` (Ctrl+Alt+Del and the like), `Disconnect`.

#### 5.2 Frames
- **The session still renders.** It uses its EGL context, scaler and smart sizing as now, at the tab's size in device pixels, into a small pool of buffers instead of a window. The app shows them 1:1, so no second scaling pass happens and the quality work on scaling is kept.
- **Path 1, shared memory (works everywhere, WSLg included).** The session reads back only the damaged rectangles into a memfd. The app uploads only those rectangles into its own texture in a `GtkGLArea`. (GTK 4.14 can't update part of a memory texture; GTK 4.16's `GdkMemoryTextureBuilder` can, so that path becomes simpler where 4.16 exists.)
- **Path 2, dmabuf (bare metal).** The session exports its render target (`EGL_MESA_image_dma_buf_export`). The app wraps it with `GdkDmabufTextureBuilder` (GTK 4.14), passing the damaged region, and puts it in a `GtkGraphicsOffload`, so the compositor can scan it out directly: no copy, and no extra frame of latency.
- **The path is chosen once per session** by what both sides support, and the statistics overlay shows it.
- **Pacing:** the session renders the next frame only after the app has released a buffer (`Release` sent after GTK presents it). The FrameAcknowledge pacing from M3 then follows the tab's real presentation.

#### 5.3 Input in a tab
- **Keyboard:** GTK key events carry the hardware keycode (evdev + 8), sent as evdev codes and mapped by the session's existing `keymap`. Lock states come from `GdkDevice`. Following `keyboardhook`, the app calls `gdk_toplevel_inhibit_system_shortcuts` while the viewport has focus, so Alt+Tab and Win go to the remote. Ctrl+Alt+Home gives keys back, as in mstsc. Ctrl+Alt+Break toggles full screen, and the app's own shortcuts work only while keys are given back.
- **Mouse:** positions in widget coordinates, sent with the scale. Every button. Smooth and high-resolution scrolling turned into value120.
- **Touch and pen:** `EventControllerLegacy` for touch, and `GestureStylus` for pressure and tilt.
- **Relative mouse:** GTK has no pointer lock. The app binds `zwp_pointer_constraints_v1` and `zwp_relative_pointer_v1` itself, on GTK's own Wayland connection (through `gdk4-wayland`, with a separate event queue). If that fails, the tab offers to detach into the session's own window, where relative mouse works now.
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
| P5 | `hostproto` and hosted sessions (§5.1–5.3), shared-memory path first, then tabs | two tabs connected, input and clipboard right; live cases; WSLg |
| P6 | Detach and attach (§5.4), the app-loss fallback, crash isolation | full screen and multi-monitor round trips; crash case passes |
| P7 | dmabuf path with offload, relative mouse in a tab, tab thumbnails | measured on bare metal (see testing) |
| then | CI, Flatpak, deb, rpm (as already planned), now including the new crates | |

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
2. **Session ↔ host without GTK:** a test host in Rust drives `rustytsc-session --host-fd`. It checks buffer pools, damage, release pacing, detach and attach, and the session refusing a malformed host. Feasibility to check in P5: **a local RDP server for these tests**, built from the vendored FreeRDP (`server/Sample` or `shadow`), so frames and input can be tested end to end with no Windows host. If it works, it also gives CI its first end-to-end test.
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
- **A local RDP test server** may not support GFX (Sample) or may need X11 (shadow). If neither works, step 2 runs against recorded replays only.
- **One more crate** (`argon2`), unless scrypt is preferred.

## Versions
**The minor version is the percentage of the whole project done**, so 0.64.0 means about 64 %, and 1.0.0 means everything below is done. Each part has a weight (its share of the whole work) and a share done:

| Part | Weight | Done | Counts | What is left |
|---|---|---|---|---|
| M0 Foundation | 8 | 100 % | 8.0 | |
| M1 First pixels | 12 | 100 % | 12.0 | |
| M2 mstsc fullscreen | 10 | 95 % | 9.5 | HiDPI, fractional scaling and shortcut capture checked on bare metal |
| M3 Acceleration | 10 | 90 % | 9.0 | zero-copy H.264 and relative mouse on bare metal |
| M4 Redirection | 12 | 75 % | 9.0 | smart cards, serial ports, touch and pen, PipeWire output, location from GeoClue |
| M5 Enterprise | 12 | 55 % | 6.6 | RD Gateway checked live, Kerberos/KDC proxy, smart card logon, Entra ID, RemoteApp transparency |
| P1 Settings catalog | 4 | 100 % | 4.0 | |
| P2 Single instance | 2 | 100 % | 2.0 | |
| P3 Connections directory | 4 | 100 % | 4.0 | |
| P4 Manager window | 7 | 100 % | 7.0 | |
| P5 Tabs (hosted sessions) | 8 | 80 % | 6.4 | two tabs at once (needs a second account), questions over the manager, system shortcuts captured in the app's windows, the test server check |
| P6 Detach and attach | 4 | 75 % | 3.0 | live cases for the app dying and a session crashing |
| P7 dmabuf, relative mouse in tabs, thumbnails | 3 | 0 % | 0 | |
| CI and packages (Flatpak, deb, rpm, notices) | 4 | 0 % | 0 | |
| **Total** | **100** | | **80.5** | |

Recounted 2026-12-17 (P5 and P6 checked against the code): 80.5 %. The version still says 71 until the next finished milestone is tagged. Set 2026-12-09: **0.64.0**, tagged `v0.64.0`. P4 done 2026-12-09: **0.71.0**, tagged `v0.71.0`. Patch merges since: 0.71.1 (the dialog first, Connections… for the manager, share buttons), 0.71.2 (export and import with a password), 0.71.3 (P5 so far: sessions in tabs and in windows of the app, the memory pass, review fixes #12 to #15), 0.71.4 (three unused dependencies gone, png and toml updated), 0.71.5 (classic drawing at full speed, tabs with two read-backs in flight, the test panel in tabs, timings in the perf line).

**How the version moves:**
- **When a milestone or step completes:** the version is recounted from this table and becomes the minor version, for example 0.72.0 after P4. The completion is tagged `vX.Y.0`, and the table is updated in the same merge.
- **Merges between milestones:** a feature branch, a fix or an optimization raises the patch version (0.64.1, 0.64.2, ...) and gets no tag.
- **1.0.0:** every row at 100 %.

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
