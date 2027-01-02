# Plan: protocols other than RDP (2026-12-20)

**Built:** VNC since 1.1.0 (V1 to V6; V7's SSH tunnels came in 1.11.0 and Proxmox's consoles
in 1.15.0), and SPICE since 1.11.0 (S1 to S6). **Left:** SPICE machines with 3D acceleration,
and smart cards once RDP has them. What follows is the plan as it was made, with what came of
it under each "Progress"; code comments cite its sections.

What it would take for rustytsc to connect with VNC and then SPICE. Decided (the user,
2026-12-20):
- **It comes after 1.0** (1.0.0 was released 2026-12-21).
- **RDP becomes the first of several protocol modules** (V1), each a crate chosen when
  rustytsc is built.
- **VNC is our own RFB client** (V2).
- **One user interface for every protocol**, the one RDP has: only the protocols'
  features differ, so an improvement to the interface reaches every protocol.
- **SPICE comes after VNC** (S1 to S6).
- **More than other clients offer, within strict specification compliance:** our
  graphics and audio pipelines and the protocols' own options used to the full (see
  "Ahead of other clients").

Then the work in phases, each with its size, its tests and what it leaves out.

## In short

- **VNC is a good fit.** Its protocol (RFB, RFC 6143 and the community extensions) is
  small and fully written down, and rustytsc's pieces around the protocol (the Wayland
  windows, the GPU compositor, full screen on several monitors, tabs, the directory, the
  keyring, the prompts) can serve it nearly unchanged. Most of the work is one new crate
  (an RFB client in Rust) and one seam: before V1 the session process used the
  `freerdp` crate's types everywhere.
- **SPICE comes after VNC**, through spice-client-glib, for libvirt, Proxmox and oVirt
  VMs.
- **SSH and other terminals are not a fit.** They are text in a terminal widget, not a
  desktop in a Wayland window: a different product.
- **VNC is testable without Windows**, so more of its checks can run by themselves than
  RDP's: TigerVNC's `Xvnc` runs beside them (`scripts/vnc-smoke.sh`).

## Decisions

All three are taken (the user, 2026-12-20); the reasoning stays for the record.

1. **Is it part of the project?** rustytsc is "mstsc, with every feature that can work on
   Linux". VNC widens that (the Remmina space). If it is part of the project, the
   Versions table in PLAN.md gets new rows and the share done drops: with VNC weighted
   about 16, the total becomes 116 and 86.1 counted becomes about 74 %. If it comes after
   1.0, it gets its own table then and nothing moves now. **Decided: after 1.0** (the
   user, 2026-12-20).
2. **Our own RFB client, or a library?**
   - libvncclient (LibVNCServer): GPL-2.0, so the packages would have to be GPL. No.
   - gtk-vnc (its `gvnc` core): LGPL-2.1, fine to link dynamically, but it runs on a
     GLib main loop and owns its decoding, so its pixels can't go to our GPU compositor
     as operations, and its security types and errors arrive in its own terms.
   - Rust crates (`vnc-rs`, the older `vnc`): small, few encodings, little maintenance;
     we would end up owning them.
   - **Decided: our own crate**, `crates/rfb`. RFB is a few thousand lines, and we want
     its rectangles as GPU operations, its errors in our words and its parsing fuzzed (a
     server's bytes are untrusted, as in SECURITY.md).
3. **Which other protocols?** **Decided: VNC, then SPICE**, nothing else (see "Other
   protocols").

## Where RDP is tied in today

As it was on 2026-12-20, before V1; what V1 changed is under "V1", Progress.

| Layer | Where | How tied |
|---|---|---|
| Session process | `crates/session` (16.5k lines) | Uses `freerdp`'s types in about 20 files: `InputEvent`, `MouseButton`, `Rect`, `GfxFrame`/`GfxOp`, `ClipFormat`, `DisconnectReason`, `RailEvent`; `bridge.rs` implements `freerdp::Handler`; `main.rs` builds `freerdp::Settings` from an `.rdp` file. |
| Protocol | `crates/freerdp`, `freerdp-sys` | All RDP. Stays as it is; it becomes one backend of two. |
| Keys | `InputEvent::Key { scancode }` | RDP scancodes (XT set 1). VNC's plain key event needs an X keysym; QEMU's extended key event takes the same scancodes. |
| Clipboard | `session/src/clipformat.rs` | Windows clipboard formats (CF_UNICODETEXT, "HTML Format", "Rich Text Format", CF_DIB). VNC's Extended Clipboard has text, RTF, HTML and DIB too, so the backend maps them onto the same ids. |
| Settings | `crates/rdpfile` catalog, `crates/directory` | Every setting is an `.rdp` key; the directory's nodes hold `.rdp` keys and inherit through the catalog. |
| Launch | `launcher/src/spawn.rs` | Writes an `.rdp` file and starts `rustytsc-session -- file.rdp`. |
| Prompts | `crates/promptproto` | `AuthKind::Server` asks for a user and a password; certificates carry X.509 details. |
| Tabs | `crates/hostproto` | Protocol neutral already (frames, evdev keys, cursor, clipboard, Ctrl+Alt+Del). Nothing to change. |
| The dialog | `launcher/src/window.rs` | mstsc's pages, drawn from the catalog. Becomes every protocol's dialog (see "One user interface"). |
| Live tests | `crates/livetest`, `tests/live/cases.toml` | Generates `.rdp` cases. |

## One user interface for every protocol

What RDP has today is the interface for every protocol: one dialog, one manager, one
connection bar, the same tabs and windows, the same prompts, the same preferences. Only
the protocols' features differ. An improvement to any of them reaches every protocol in
the same merge, because none of that code knows which protocol it shows.

**The rule:** interface code never asks which protocol a connection uses. It asks two
things instead:
- **The catalog:** does this setting apply to this connection's protocol?
- **The connection's Capabilities:** can this session do this action?

Only module glue (the session's backend start, the launcher's file reading) names a
protocol. A unit test keeps it so, by failing when `launcher/src` or `session/src/app`
names a protocol outside the glue files.

**One catalog, not one per protocol.** `rdpfile::catalog` stays the single list of
settings, and each `Setting` gains `protocols`: the protocols it applies to. Each module
crate contributes its own rows, joined at build time.
- **Shared settings keep their `.rdp` keys** and their one row, label, tip and default:
  the computer, user name, the window's size, full screen, monitors and which ones, the
  connection bar, statistics, the clipboard, keyboard capture, the window title. A change
  to one of them (a better picker, a new tip) is a change for every protocol.
- **Protocol settings get a prefix** (`vnc `, `spice `), as rustytsc's own keys have
  `rustytsc `, and sit on the existing pages, in the section where they belong: VNC's
  security types on Security, its quality and compression on Experience, view only on
  General.
- **Same meaning, same setting.** When two protocols have the same feature (sound
  playback in RDP and SPICE, USB in RDP and SPICE), it is one row with both protocols, not
  one row each.

**The dialog:**
- `rustytsc` with no arguments opens mstsc's compact dialog, as today. Typing
  `vnc://host` or `spice://host` in "Computer" picks that protocol.
- Show Options adds a "Protocol" row at the top of General (RDP, VNC, SPICE: those built
  in). Changing it redraws the pages.
- A setting that doesn't apply to the protocol is **hidden**, not greyed: greying stays
  for "only when another setting is on", as the UI conventions say. A page with nothing
  left for the protocol (Gateway, RemoteApp for VNC) is hidden too.
- Tips, security signs, the advanced switch, search and undo work as they do, for every
  row. New rows follow the UI conventions: a tip for each, a "Security:" paragraph and
  the yellow sign where it weakens something (VNC authentication, no encryption).

**The manager:** one tree; groups can hold connections of any protocol. A group's
shared settings inherit to all of them, a protocol's settings only to that protocol's
connections. Each connection shows its protocol as a small label beside its name, and the
search finds it (`vnc`). New Connection opens the same dialog with RDP chosen.

**Sessions:** the same windows, tabs, full screen, connection bar, statistics overlay,
test panel and shortcuts. The bar's menu items the connection can't do are hidden, by its
Capabilities (no RemoteApp or devices for VNC). Statistics show the same lines, each
filled by the backend (codec, frames, bandwidth, round trip).

**Prompts:** the same credential, certificate and consent dialogs, with the wording
carried in promptproto (a password without user name for VNC authentication; "the
server's key" instead of "certificate" for RA2).

**Files:** the session reads one key-value format for every protocol (the `.rdp` syntax
that `rdpfile` reads and writes losslessly, with `rustytsc protocol:s:vnc`). Save As
writes `.rdp` for RDP, and `.rustytsc` (the same syntax, its own MIME type) for the others,
so mstsc never gets a file it can't use. TigerVNC and RealVNC `.vnc`, Remmina's
`.remmina` and virt-viewer's `.vv` are read on import; `.vv` also opens directly, since
Proxmox hands those out.

**The wiki:** the option pages stay generated from the catalog, with a "Protocols" column;
the pages about the app (Connection Dialog, Connection Manager, Tabs and Windows) stay one
page each, with a line where a protocol differs.

## Ahead of other clients, within the specifications

The aim is more than parity with TigerVNC's vncviewer, Remmina, RealVNC Viewer,
virt-viewer and GNOME Connections: the graphics pipeline, the audio pipeline and the app
that made rustytsc better than other RDP clients, put to work for each protocol, and the
protocols' own options used to the full. None of it at the cost of the specifications.

### Strict compliance

- **The texts we follow:** for VNC, RFC 6143 for the core and the community RFB
  specification (rfbproto) for every extension; for SPICE, the spice-protocol headers and
  the SPICE protocol documents, through spice-client-glib, and virt-viewer's description
  of `.vv` files. Each crate's docs name the section each piece follows, as the RDP
  code names MS-RDP documents.
- **Only what the server confirmed.** RFB extensions are used only after the server has
  confirmed them, as each one defines: the extended key event after the server sends its
  pseudo-rectangle, Fence after the server's first Fence, ContinuousUpdates after
  EndOfContinuousUpdates, SetDesktopSize after ExtendedDesktopSize, the Extended
  Clipboard after its capabilities. We never send a message a server hasn't agreed to.
- **Only what is written down.** No reverse-engineered or vendor-private encodings or
  security types (RealVNC's undocumented ones stay out); no private spice-client-glib
  API.
- **No guessing on bad input.** RFB messages carry no length, so an unknown message or
  encoding can't be skipped: it ends the session with a clear message, never a guess at
  the rest of the stream. We only ask for encodings we decode.
- **The spec's own rules, even where others bend them:** basic cut text is Latin-1 (UTF-8
  goes through the Extended Clipboard only); the pixel format we ask for is the one we
  read; DesktopSize and ExtendedDesktopSize answers, including refusals, are acted on and
  shown, not ignored.
- **Tested against a strict peer:** `crates/rfb`'s tests include a test server of our
  own, in Rust, that follows the specification to the letter and fails the test on any
  violation (an unconfirmed extension, a wrong length, a message out of order), and a
  misbehaving mode that sends malformed and truncated messages the client must refuse
  cleanly. It runs in `cargo test`, before any real server.

### VNC: what we add

| Where | What | Within the spec through |
|---|---|---|
| Graphics | Every rectangle as a GPU operation: CopyRect a GPU copy, fills GPU fills, decoded pixels uploaded only where they changed | the encodings as defined; our side only |
| Graphics | Tight's JPEG decoded to YUV and converted on the GPU by the shader H.264 already uses, instead of on the CPU | Tight's JPEG as defined |
| Graphics | H.264 decoded by NVDEC or VA-API through `crates/media`, with the software fallback | Open H.264 (encoding 50), when the server offers it |
| Graphics | Pixel-exact at 200 % and fractional scales; the server's desktop sized in device pixels; when a fixed-size desktop must be scaled, a sharp GPU filter rather than plain bilinear | ExtendedDesktopSize; scaling is our side only |
| Pacing | Updates requested at the screen's frame rate and as frames are shown, pipelined over Fence and ContinuousUpdates on slow links; none while the window is hidden or the tab not drawn (as Suppress Output does for RDP), so the server stops encoding for nobody | FramebufferUpdateRequest, Fence, ContinuousUpdates |
| Quality | Quality and compression chosen by how the updates arrive, changed during the session ("Automatic", the default); a quality chosen in the file stays as chosen | the quality and compression level pseudo-encodings, sent again with SetEncodings |
| Quality | A picture that stands still made exact: what came as JPEG is asked for again without JPEG, a part at a time, once nothing has moved for half a second | SetEncodings without a quality level, then a FramebufferUpdateRequest that isn't incremental, for the part |
| Cursor | Drawn by the compositor as the real cursor, with alpha: no lag behind the mouse | Cursor and the VMware alpha cursor pseudo-encodings |
| Input | Layout-independent keys; lock keys kept in step; relative mouse with the pointer locked on QEMU; back and forward buttons; smooth scrolling summed into whole steps so it neither drops nor doubles | QEMU extended key event and LED state, QEMU pointer motion change, extended mouse buttons (each where offered) |
| Clipboard | HTML, RTF and images both ways, fetched only when pasted (large copies cost nothing until used), shared with the other tabs | Extended Clipboard's notify, request and provide |
| Sound | QEMU's audio through the jitter buffer, drift correction and PipeWire output RDP uses | the QEMU audio client message, where offered |
| Network | A dead link noticed within seconds, and the session reconnected by itself, the same picture coming back (a VNC desktop outlives its connection) | Fence as a keepalive; a new connection |
| Insight | The statistics overlay: encodings in use, bandwidth, round trip, decode and draw times | our side only |

### SPICE: what we add

| Where | What | Within the spec through |
|---|---|---|
| Graphics | The library's invalidated rectangles uploaded to the GPU and composed there, pixel-exact at any scale, instead of a full repaint | the display channel's primary surface |
| Graphics | Video streams decoded on the GPU (VA-API, NVDEC) by giving GStreamer's hardware decoders the first rank (measured and left out, 2026-12-30: see S6) | the library's GStreamer decoding |
| Graphics | Local VMs with 3D (virgl): the guest's frames imported as dmabufs, never copied | the display channel's GL scanout, over `spice+unix` |
| Sound | Playback and the microphone through our jitter buffer, drift correction and PipeWire, the measured device delay reported to the guest for lip sync | the playback channel's data and delay signals |
| Input | Relative mouse with the pointer locked in server mouse mode; shortcuts captured; smooth scrolling | the inputs channel, both mouse modes |
| Clipboard | Rich formats, and files pasted into the guest as RDP's file paste does | the agent's clipboard and file transfer |
| Network | Auto-reconnect, and the same statistics overlay | the library's connection signals |

### Several monitors, per protocol

RDP's full screen on chosen monitors (one surface per monitor, each at its own scale,
monitors added and removed during the session, the remote desktop told where each
monitor's edges are) is the model. The same settings ("Use all my monitors", the monitor
picker, span) serve every protocol; what each server allows decides how close we get.

| Case | What the server allows | What we do | Others today |
|---|---|---|---|
| VNC, a server that resizes and takes a layout (TigerVNC's `Xvnc`) | ExtendedDesktopSize's SetDesktopSize with one screen per monitor | As RDP: the remote desktop gets our monitors' layout, sizes in device pixels, one full-screen surface per monitor, monitors followed when added or removed | TigerVNC's viewer: all or selected monitors. Remmina: none for VNC |
| VNC, a fixed desktop that reports its screens (ExtendedDesktopSize without resize) | The server's own screens list, read only | **Each remote screen full screen on a local monitor**, picked in the monitor picker (remote screen 1 on my left monitor, 2 on my right), scaled where sizes differ; the pointer crosses from one to the next as the remote screens touch | Mostly the whole picture on one monitor, or stretched over all; RealVNC shows one remote screen at a time |
| VNC, a fixed desktop that says nothing of its screens | DesktopSize only | The whole picture, on one monitor or spanned over the chosen ones, scaled as smart sizing does | The same |
| VNC, QEMU with several heads | One VNC server per head (`head=`), each a connection of its own | One session with one connection per head (`vnc heads`): one desktop of the heads side by side, each head full screen on a monitor of ours with several, one pointer crossing between them. QEMU places no head anywhere (V6's step 7 has the probe): the pointer goes through the first head as a place in the whole desktop, or, on a machine with a tablet bound to each head, through the head it is over | Separate viewer windows, one per head |
| SPICE, a guest with the agent | Several displays (heads of one device, or one device each), and the agent's monitor layout | As RDP: the guest gets our monitors' layout, one full-screen surface per monitor (no separate windows to arrange), monitors followed; in client mouse mode each pointer event names its display, so the pointer crosses cleanly | remote-viewer: a window per display, made full screen, with a monitor mapping setting |
| SPICE, no agent | Fixed-size displays | Each guest display on a picked local monitor, scaled where sizes differ | The same, in separate windows |

The display and monitor code is the session's own and protocol-free: the backend only
reports its screens and takes the layout (V1's `Backend` gains `screens()` beside
`send_layout`).

### Several connections at once

What a second connection to the same computer gives depends on the server, and the
dialog's tips say so in plain words:
- **Separate sessions** (two `Xvnc` displays, two RDP sessions, two VMs): isolated
  desktops, each with its own windows. A window can't be dragged from one to the other;
  only the clipboard (text, pictures, files through file paste) goes between them, and
  rustytsc's clipboard already crosses tabs.
- **The same desktop, viewed twice** (VNC's shared flag, most Windows and macOS VNC
  servers): both show the same screen, not two desktops.
- **Heads of one machine** (QEMU's heads over VNC, SPICE's displays): one desktop over
  several monitors, so windows do move between them, inside the guest. That works only
  when the client treats the heads as one session with one pointer, as the table above
  does, not as unrelated windows.

### The app, for every protocol

Everything rustytsc already does around the session comes with each protocol at no extra
cost: tabs and windows that detach and come back, full screen on chosen monitors, the
encrypted directory with inherited settings, the keyring, the notification area, the
connection bar, shortcut capture, the live test runner.

### "Better" is measured, not claimed

Each line above that says we do better gets a measurement before the README or the wiki
says so: `scripts/compare-vnc.sh` and `scripts/compare-spice.sh`, in the manner of the
compare scripts we have, run the same desktop and the same scripted motion and video
through rustytsc, TigerVNC's vncviewer, Remmina and remote-viewer, and record CPU per
frame, input-to-picture latency (a test pattern that answers a key), bandwidth and frame
rate. The wiki's Graphics and Performance page gets their figures, as it has RDP's
"12 % against 47 %".

## Phases

Sizes are relative weights (the whole of RDP up to 1.0 is 100).

### V1. Protocol modules (weight 3, no change in behavior)

RDP becomes the first protocol module, and each new protocol is another. A module is a
crate, chosen when rustytsc is built (a cargo feature), not a library loaded at run time:
Rust has no stable ABI, a loaded library is code the Flatpak and the packages can't vouch
for, and there will be two or three protocols, not dozens.

**What a module provides**, through `crates/remote`, a new crate with no protocol in it:

| Part | What it is | RDP's today |
|---|---|---|
| Shared types | Input (scancode and keysym), buttons, rectangles, GPU frames and operations, pointer updates, clipboard formats and events, credentials, certificate details, the reason a session ended | in `freerdp`, which re-exports them from `remote` so its callers keep compiling |
| A connection | `trait Backend`: send input, clipboard offer, request and answer, resize, monitor layout, frame acknowledgement, show output, statistics, disconnect; events come back on one stream | `freerdp::SessionHandle` and `Handler`, joined by `session/src/bridge.rs` |
| Capabilities | What this connection can do: resize, several monitors, sound, rich clipboard, files, devices, RemoteApp, gateway. The bar, menus and dialog hide what it can't | implicit: everything |
| Extensions | What only one protocol has, as that module's own event and command enums (`Event::Rdp(RdpEvent)`), handled by code in the session that only runs when the capability is there | RemoteApp (`app/rail.rs`, 2,000 lines), devices, gateway messages |
| Settings | Its rows in the one catalog (keys, defaults, inheritance, the protocols each applies to, and the page, section, label and tip the dialog and the wiki tables are drawn from) | `rdpfile::catalog`, which already drives the dialog's pages |
| Files and addresses | Its file format (read, write, import, export with trust checks), its URL scheme and default port | `rdpfile`, `rdpfile::trust` |
| Prompts | Which credential and certificate questions it asks, in promptproto's terms | `AuthKind::Server`, `Gateway`, smart card and FIDO PINs |
| Tests | Its smoke scripts and test server, its live cases | rt-server, the smoke scripts, `livetest`'s `.rdp` cases |

**What stays shared, protocol-free:** the session's windows, compositor, full screen and
monitors, connection bar, keyboard capture, cursor, clipboard conversion
(`clipformat.rs`), keyring, sound output; the launcher, manager, tabs (`hostproto` is
already protocol-free), directory and its encryption.

**The rule for the line:** a type or call goes into `remote` only when two protocols need
it. Until the RFB crate exists, RDP's needs are a guess at the shape, so V1 was to be
done alongside V2, with the RFB crate checking each piece. Decided otherwise (the user,
2026-12-21): V1 is finished, and merged, before V2 begins. What V1 guessed at is listed
under Progress, for V2 to check.

**Steps, each with every test passing** (commits on the branch; one merge into main
when V1 is complete: the user, 2026-12-21):
1. `crates/remote` with the shared types; `freerdp` re-exports them.
2. `trait Backend` and the event stream; `bridge.rs` becomes RDP's module glue.
3. Capabilities; the bar and menus read them.
4. RemoteApp, devices and the gateway behind RDP's extension enums.
5. The catalog's `protocols` field (every row RDP for now), the dialog and the bar
   hiding what doesn't apply, and the test that interface code names no protocol.

**Done when** every unit test and smoke script passes unchanged, with no new outside
dependency, and rustytsc still builds with RDP alone.

**Progress:** all five steps built 2026-12-21 on the branch `v1-protocol-modules`,
merged 2026-12-22 as 1.0.6 (a patch: nothing changes for the user).

- **Step 1:** `crates/remote`, with no protocol in it, has what a session shares with
  any protocol: `InputEvent`, `MouseButton`, `Rect`, `GfxOp`, `GfxFrame`, `Frame` (the
  picture drawn on the CPU), the pointer types, `ClipFormat`, `ClipboardEvent` and the
  text formats' ids, `Credentials`, `CertificateInfo` and `CertificateDecision`, and
  `Timing`. `freerdp` re-exports them, and the session's shared code names them as
  `remote`'s.
- **Step 2:**
  - `remote::Backend` is the connection as the session controls it: input, the
    clipboard's offer, request and answer, resize, monitor layout, frame
    acknowledgement, show output, file copy, statistics, disconnect and join.
    `freerdp::SessionHandle` implements it, and the session's `App` holds a
    `Box<dyn Backend>`.
  - `remote::Stats` is what the statistics overlay shows whatever the protocol: the
    counters, and the codec and the transport as the module words them.
  - `remote::EndReason` is why a session ended, in the session's terms: local, ended by
    the server (a line for the log, and whether it was unexpected), or an error in
    words. `bridge.rs` makes it from FreeRDP's `DisconnectReason` and the ERRINFO code.
  - The events (`Event`, `ClipEvent`) and the state a connection shares with the
    Wayland thread (`Shared`) are in `session/src/events.rs`; `bridge.rs` is RDP's glue
    alone: FreeRDP's `Handler`, which sends those events.
- **Step 3:**
  - `remote::Capabilities` has the eight of the table above; `Backend::capabilities`
    reports them, and RDP's are everything.
  - The session keeps them (`App::set_capabilities`) and tells the app, over hostproto
    (`ToApp::Capabilities`, version 8).
  - **What reads them:** `resize` and `remote_app`. A desktop that can't be resized is
    scaled to its view instead, and the tab's and the session window's scaling menus
    leave "Resize the Remote Desktop" out for it: the one item of the bar and the menus
    that a connection may not be able to do today (the bar's buttons and the menus'
    other items act on our side). RemoteApp's events run only for a connection that has
    RemoteApp.
  - **Not exercised end to end:** no module reports a capability off yet, so that path
    has unit tests only (the scaling a fixed desktop gets, the menu's choices, the bits
    over hostproto) until VNC brings a fixed desktop.
- **Step 4:**
  - What only RDP has crosses between the Wayland thread and RDP's glue as RDP's own
    enums, both in `bridge.rs`: `Event::Rdp(RdpEvent)` one way, `RdpCommand` the other,
    with RemoteApp's events and commands in them. `bridge::command` is the one place
    that gets RDP's handle back from the Backend (`as_any`). The app's event loop hands
    what it doesn't know to `module_event` in `app/rail.rs`.
  - **The gateway:** the RD Gateway's messages are `session/src/gateway.rs`, RDP's
    glue, out of `prompt.rs`. The credentials prompt takes `prompt::Request`, in
    promptproto's terms (who the credentials are for); the bridge words RDP's
    `AuthRequest` that way.
  - **Devices:** the device listing (`--list-devices`) takes the USB devices a module
    found, in its own type; `main.rs` gives it FreeRDP's.
  - **Shared after all**, since the session's shared code takes them: `FileCopy` (the
    clipboard's files, with `Copying` for the notice), `AudioOutput` (where a module's
    decoded sound goes) and `Frame`.
  - **What names `freerdp` in the session now**, 7 files where 23 did before V1: the
    glue (`main.rs`, `bridge.rs`, `gateway.rs`, and RemoteApp's `app/rail.rs` and
    `app/icons.rs`), `cli.rs` (mstsc's command line; the location's limits), and a
    test in `render/compositor.rs` (FreeRDP's constants as the reference).
- **Step 5:**
  - `rdpfile::catalog::Protocol` (RDP alone) and `Setting::protocols`: every row is
    RDP's. `Setting::applies_to` answers the interface's first question.
  - The dialog shows a row only when it applies to the protocol of the connection it
    holds (`model::shown`), in the pages and in the search. Groups and pages left
    empty are hidden, as they were for the advanced settings.
  - The test `interface_code_names_no_protocol` (in `rdpfile`'s catalog tests) fails
    when `launcher/src` or `session/src/app` names a protocol, its module's crate or
    its glue, outside the glue files (`app/rail.rs`, `app/icons.rs`). A glue file that
    names nothing fails it too, so the list stays current.
- **Guesses, for V2 to check** (decided 2026-12-21, the user: V1 is finished before V2
  begins, so the RFB crate checks these after the fact, not alongside; checked
  2026-12-22 in V2's step 5, with the answers there):
  - `Stats`: whether RFB's counters fit the same lines (it has no round trip or
    bandwidth measurement of its own).
  - `FileCopy`, `AudioOutput` and `Frame`: only RDP uses them so far.
  - `InputEvent::Key` has the scancode only; the keysym comes when RFB needs it.
  - `prompt::Request` has promptproto's four kinds; VNC's password without a user
    name is a fifth.
  - Six capabilities have no reader yet (several monitors, sound, rich clipboard,
    files, devices, the gateway): each gets one with what it hides.
- **Not V1's, and where it comes:**
  - A cargo feature for each module, and `main.rs` choosing the backend to start:
    V3, when there is a second module.
  - The file's `rustytsc protocol` key, the dialog's "Protocol" row and the pages
    redrawn when it changes, each module's rows joined into the catalog at build time:
    V4. Until then `Protocol::of_file` is RDP for every file.
  - The wiki's "Protocols" column: V5.
- **Checked by:** 670 unit tests (658 before V1) and clippy. On WSLg at 3862c52 (2026-12-22), CI's
  `smoke` job run here, each script on a headless desktop of its own: all 17 scripts
  passed (checks: test-server 5, tabs 22, prefs 14, session 60, launcher 190, shortcut
  14, input 49, outputs 118, rt-server 82, clip 92, sound 63, display 84, gfx 63,
  classic 50, devices 62, consent 41, reconnect 30), and the 34 unattended live cases.
  The gfx script's system-FreeRDP case ran on a `--features system` build made from
  this branch. Six checks skipped, for want of a PipeWire in WSL (the microphone's
  streams, the tone heard at the sink, FreeRDP's own sound output, a bare PipeWire):
  CI has one and requires them. One RemoteApp session on the Windows host (Notepad,
  `--debug=rail`, read through its log): signed in, its window drawn, its commands
  sent (Move, Activate), ended cleanly.

### V2. The RFB crate (weight 6)

`crates/rfb`: pure Rust, no Wayland, its own thread per connection, reading from any
`Read + Write` (TCP, TLS, or an SSH child's pipes later).

- **Handshake:** versions 3.3, 3.7 and 3.8; ServerInit; SetPixelFormat (always 32-bit
  BGRA, so decoders write what the compositor takes); SetEncodings in our order of
  preference.
- **Security types, strongest first:**
  - VeNCrypt (19) with X509Plain / X509Vnc / X509None: TLS through the `openssl` we
    already use, the server's certificate through the certificate prompt and its pins.
  - RA2 / RA2ne (5, 6; TigerVNC 1.12+): RSA-AES with the server key's fingerprint trusted
    on first use, through the same prompt with its own wording.
  - Apple Remote Desktop (30): for macOS Screen Sharing (user name and password).
  - VNC authentication (2): DES over an 8-character password. Allowed, with the security
    sign and a plain warning that the session isn't encrypted.
  - None (1): only when the file says so, with the same warning.
- **Encodings:** Raw, CopyRect, RRE, Hextile, ZRLE (one zlib stream), Tight (four zlib
  streams, fills, palettes, gradient, JPEG through libavcodec's MJPEG decoder, which
  `crates/media` already loads, or `zune-jpeg`), TightPNG. Open H.264 (50) comes in V6.
- **Pseudo-encodings:** Cursor and Cursor With Alpha (VMware's own cursor encoding is
  left out: see Progress), DesktopSize,
  ExtendedDesktopSize (resize and the screens list: several monitors on servers that
  support it, such as Xvnc), LastRect, QEMU extended key event and LED state, Extended
  Clipboard (UTF-8 text, RTF, HTML, DIB; plain Latin-1 cut text otherwise). Fence,
  ContinuousUpdates, QEMU pointer motion change, extended mouse buttons and QEMU audio
  come in V6.
- **Confirmation state:** one table of what the server has confirmed, which every send of
  an extension message checks (see "Strict compliance").
- **Output as GPU operations on surface 0:** CopyRect is `Copy`, solid fills are `Fill`,
  decoded rectangles are `Upload`, H.264 is `UploadYuv`; one FramebufferUpdate is one
  `GfxFrame`. The next incremental FramebufferUpdateRequest goes out when the app
  acknowledges the frame, the same pacing (and Suppress Output while hidden) as RDP's
  graphics pipeline.
- **Tests:** unit tests per message and per decoder from hand-built vectors; the strict
  test server and its misbehaving mode (see "Strict compliance"); `cargo fuzz`
  targets for the message reader and each decoder; recorded server streams replayed
  through the crate, checked by framebuffer hash (`tests/rfb/*.bin`, recorded once from
  Xvnc, x11vnc, wayvnc and QEMU).

**Steps, each with every test passing** (commits on the branch v2-rfb-crate; one merge
into main when V2 was complete, on the user's go, as V1 was):
1. The crate, the handshake, the core messages both ways, Raw and CopyRect as GPU
   operations, the strict test server and its misbehaving mode.
2. The security types: VNC authentication, VeNCrypt, RA2 and RA2ne, Apple Remote
   Desktop, each against the strict server; what the session must ask the user comes
   out as questions the crate's caller answers (a password alone, a name and a
   password, a certificate, a key's fingerprint).
3. The encodings: RRE, Hextile, ZRLE, Tight with JPEG, TightPNG, each decoder with
   vectors made by hand and the strict server sending it.
4. The pseudo-encodings and the table of what the server confirmed: Cursor and the alpha
   cursor, DesktopSize, ExtendedDesktopSize, LastRect, QEMU's extended key event and LED
   state, the Extended Clipboard.
5. The connection's thread and `remote::Backend`: input (keysyms, or scancodes where
   QEMU's extension is confirmed), updates paced by the frame's acknowledgement, no
   requests while hidden, the counters, the capabilities; V1's guesses checked, and
   `remote` changed where they were wrong.
6. The `cargo fuzz` targets, and the recorded streams replayed by framebuffer hash, with
   the tool that records them.

**Progress:** all six steps built 2026-12-22 on the branch `v2-rfb-crate`, merged the
same day as 1.0.8 (a patch: nothing changes for the user).

- **Step 1 is built:** `crates/rfb` depends on `remote` and `thiserror` alone.
  - **The handshake** (`handshake.rs`; RFC 6143, 7.1 and 7.3): the version answered is
    the highest of 3.3, 3.7 and 3.8 not above the server's (3.4 to 3.6 are 3.3, as the
    RFC says; above 3.8 is 3.8); 3.3's server decides the security type, later ones list
    theirs; SecurityResult after None comes in 3.8 only; a refusal carries the server's
    reason. Security type None is taken only when `Options::allow_none` is set.
  - **The client's messages** (`client.rs`; 7.5): SetPixelFormat (ours is 32 bits,
    little-endian, blue lowest: `PixelFormat::BGRX`, the bytes `GfxOp::Upload` takes),
    SetEncodings, FramebufferUpdateRequest, KeyEvent, PointerEvent (kept inside the
    desktop), ClientCutText (Latin-1; a character it lacks becomes "?", and the caller
    is told).
  - **The server's messages** (`connection.rs`; 7.6 and 7.7): `Connection::read` gives
    one event at a time. A FramebufferUpdate is one `GfxFrame` on surface 0 with a frame
    id to acknowledge; Raw is `Upload` (in strips of 4 MB, the unused fourth byte made
    alpha 255), CopyRect is `Copy`; past `MAX_BATCH_BYTES` an update comes in parts, the
    earlier ones with no id. Bell and ServerCutText are events; SetColourMapEntries is
    read and means nothing (we asked for true colour).
  - **Untrusted bytes:** a rectangle or a copy outside the desktop, an encoding we didn't
    ask for and a message type we don't know end the session with what was wrong
    (`Error::Protocol`). No memory follows a length the server gave before the bytes
    arrived: a name or a reason is kept to 1 KB and refused past 1 MB, a clipboard text
    past 16 MB is read and dropped. A desktop above 16384 a side or 8192×8192 in all,
    or with no pixels, is refused.
  - **The strict test server** (`testserver.rs`, in the crate's tests and behind the
    feature `testserver` for other crates): it keeps a framebuffer, plays a script,
    sends pixels in the format the client set (its own, 16-bit big-endian, if none), a
    full update for each request that isn't incremental and one scripted update for each
    that is, and stops at the first rule the client breaks: a version not offered, a
    security type not listed, padding that isn't zero, a pixel format that isn't true
    colour or doesn't fit its pixel, an encoding named twice or described nowhere, a
    request or a pointer outside the desktop, a message type it doesn't know. `Canvas`
    draws the client's `GfxOp`s in memory, and the test compares it with the server's
    framebuffer to the byte.
  - **Its misbehaving mode:** 18 faults at that step (not RFB, RFB 3.2, half a version, a reason cut
    short, a reason or a name of gigabytes, a SecurityResult of 7, 24 bits per pixel, a
    desktop of 65535×65535 or of no width, a rectangle or a copy outside, an encoding not
    asked for, an unknown message, pixels, an update, a colour map or a clipboard text
    cut short), each refused with its own sentence and without waiting.
  - **Checked by:** 28 tests in the crate at that step: each message's bytes against the RFC's
    layout; a whole session against the strict server (every message we sent, in order,
    and the picture); the six version answers, shared and not; the refusals in each
    version; None refused unless allowed; the 18 faults; an update in parts; strips; and
    the strict server itself, with 16 rules broken by hand, each caught.
- **Step 2 is built:** the five security types, taken in the order of the list above,
  each against the strict server. The crate now uses `openssl` (as `directory` does) and
  `zeroize`.
  - **What the user is asked** goes through `trait Ask`, which the crate's caller
    implements (V3: the session's prompts, keyring and pins): a password, or a name and
    a password; a certificate that didn't verify; an RSA key. A question refused ends
    the connection (`Error::Cancelled`, `Untrusted`, `KeyUntrusted`) with nothing of the
    user's sent. A sign-in the server turns down is `Error::SignIn` with its reason; RFB
    has no second try on the same connection.
  - **VNC authentication** (`security/vnc.rs`; RFC 6143, 7.2.2): DES through OpenSSL's
    triple DES with one key three times, since DES alone is in OpenSSL 3's legacy
    provider. Checked against FIPS 81's example.
  - **VeNCrypt** (`security/vencrypt.rs`): version 0.2; X509Plain, X509Vnc and X509None
    first, then the plain types it may list within (VNC authentication, None). The rest
    of the session runs inside TLS (`stream.rs`). The certificate is checked against the
    system's authorities, `Options::roots` and the host's name; one that doesn't verify
    goes to `Ask::certificate`, with OpenSSL's reason, before any password is asked for.
    **Not taken:** Plain without TLS (the password as it is) and the SASL types; the
    error names each. (The TLS types without a certificate, TLSNone, TLSVnc and
    TLSPlain, were left out here and taken at the end of V3, on the user's word: see
    "TLS without a certificate" under V3's progress.)
  - **RSA-AES** (`security/ra2.rs`, types 5 and 6): the server's key (1024 to 8192 bits)
    goes to `Ask::server_key` with its SHA-1 and SHA-256 fingerprints before ours (2048
    bits, made per connection) is sent; remembering an accepted key is the caller's.
    AES-EAX isn't in OpenSSL: `security/eax.rs` builds it from OpenSSL's AES (CTR and
    CMAC), checked against RFC 4493's and the EAX paper's vectors. Type 5 stays
    encrypted, type 6 encrypts the sign-in alone. The 256 variants (129, 130) and the
    two-step ones (13, 133) are not done: the specification leaves their details open.
  - **Diffie-Hellman authentication** (`security/dh.rs`, type 30: what the plan calls
    Apple Remote Desktop's; the community specification describes it under that name): a
    prime of 1024 to 8192 bits, numbers that would give the secret away refused, a name
    and a password of up to 63 bytes each.
  - **`Connection::encrypted()`** says whether the session's bytes are (TLS, or type 5):
    V3's warning reads it.
  - **The test server** does all five (a certificate and an authority made for the test,
    an RSA key, RFC 2409's prime) and has 12 more faults: 30 in all.
  - **Checked by:** 42 tests in the crate. **Not checked:** any real server. The DES,
    CMAC and EAX parts have published vectors; the order of RA2's hashes and keys, the
    padding of the Diffie-Hellman secret and VeNCrypt's bytes are read from the
    specification (and TigerVNC's behaviour as remembered), and our server was written
    from the same reading. A TigerVNC server and a Mac settle it (step 6, and V3).
- **Step 3 is done:** RRE, Hextile, ZRLE, Tight (with JPEG) and TightPNG (`decode/`).
  - **Each decoder** reads one rectangle from the stream and gives its pixels, or one
    colour when the rectangle is one (a `Fill` for the GPU; other rectangles are
    `Upload`s, in strips of 4 MB). Every place and size the server gives is checked
    against its rectangle or tile: an RRE rectangle or a Hextile one outside, more RRE
    rectangles than pixels, a Hextile tile that keeps a colour no tile gave, a ZRLE tile
    kind there isn't (17 to 127, 129), a palette index past its palette and a run past
    its tile each end the session with what was wrong.
  - **zlib** (`decode/inflate.rs`, through `flate2`, which the workspace already had):
    one stream for the connection, read only as far as the rectangle needs, so a few
    bytes that inflate to gigabytes cost nothing; compressed bytes left over that hold
    more data, or that run out early, are the server's error. A ZRLE rectangle may bring
    at most its raw size in compressed bytes.
  - **Tight** (`decode/tight.rs`): fills, and the copy, palette and gradient filters
    over its four zlib streams, each begun anew on the server's word. Checked against
    TigerVNC's decoder as read (the control byte's bits, the lengths in one to three
    bytes, twelve bytes as the least that is compressed, 2048 as the widest rectangle).
    A palette of one colour (the text has two as the least) and Tight's pixels without
    zlib (for a client that asked, which we don't) are refused.
  - **JPEG** (`decode/picture.rs`, through `zune-jpeg`: pure Rust, so the crate has no
    FFmpeg in it and its fuzz targets no C; decided 2026-12-22). A server may send JPEG
    only to a client that named a quality: `Options::jpeg` (0 to 9, off unless set) asks
    for it, and a JPEG rectangle we didn't ask for is refused. The picture must be its
    rectangle's size, which is checked before a pixel is decoded, and whole: the
    decoder runs strict, so one cut short is an error, not grey where data lacks.
  - **TightPNG** (encoding -260, the same decoder): fills and JPEG as Tight's, a PNG
    picture (the `png` crate, as the clipboard's) in place of the filters and the zlib
    streams, which it hasn't: a rectangle through them is refused. A PNG of any colour
    type and depth is read; what it has of transparency is left out.
  - **We ask for** CopyRect, Tight, TightPNG, ZRLE, Hextile, RRE, Raw, in that order,
    and the JPEG quality last where one is set.
  - **The test server** encodes RRE, Hextile, ZRLE (every tile kind), Tight (every
    filter, the four streams in turn, a stream begun anew now and then) and TightPNG
    (pictures of red, green and blue, and of a palette) from three kinds of picture:
    noise, one colour, blocks of a few colours; a script can also send bytes of its own
    as a rectangle, which is how JPEG pictures go out (two of a known gradient, made
    with ffmpeg: `tests/data`). Eight more faults: 38.
  - **Checked by:** 73 tests in the crate: vectors made by hand for each decoder and
    each tile kind, the client's picture against the server's for every encoding and
    picture on rectangles of every shape (a pixel, none, tiles whole and cut), and one
    zlib stream serving rectangle after rectangle; JPEG pictures within a few steps
    of the gradient they were made from, PNG ones exact.
- **Step 4 is built:** the pseudo-encodings (`pseudo.rs`, `clipboard.rs`; the community
  specification), asked for after the encodings: Cursor With Alpha and Cursor (unless
  `Options::cursor` is off: the server then draws the pointer into the picture),
  LastRect, DesktopSize, ExtendedDesktopSize, QEMU's extended key event, LED state, the
  Extended Clipboard. A rectangle of a pseudo-encoding is no part of the picture: its
  four numbers mean what its extension says, and one we didn't ask for is refused.
  - **The pointer** (`Event::Cursor`): BGRA with straight alpha, whichever way it came:
    pixels and a mask (a bit a pixel, alpha 255 or 0), or red, green, blue and alpha
    already multiplied, which is divided out again. The alpha shape is read in Raw
    alone (what TigerVNC sends; another encoding inside is refused with that said). At
    most 1024 pixels a side; no pixels is no pointer; the pointing pixel is kept
    inside the shape.
  - **The desktop's size** (`Event::Layout` for ExtendedDesktopSize; DesktopSize has no
    event of its own): a new size is `Reset`, `Create` and `Map` in the update's frame,
    the rectangles after it in that update are checked against it, and the next
    FramebufferUpdateRequest is for the whole picture whatever the caller says (the
    new surface is empty). A report with the size unchanged changes nothing, so a
    server that reports its screens with every whole picture isn't asked for another.
    The screens must lie inside the desktop, each with its own number. A new size goes
    through the same limits as the first (16384 a side, 64 megapixels).
  - **SetDesktopSize** (`Connection::set_desktop_size`): the answer comes as a layout
    whose cause is us, with how it went (done, prohibited, out of resources, an
    invalid layout, forwarded, or a status no text has). One that didn't take changes
    nothing here: its numbers aren't taken for the desktop's.
  - **LastRect:** an update ends there, whatever its count said.
  - **QEMU's extended key event** (`Connection::key_code`): the XT scancode in one byte,
    the extended set's with its high bit, and the keysym with it (0 where unknown).
    **LED state** (`Event::Leds`): scroll, num and caps lock.
  - **The Extended Clipboard** (`clipboard.rs`): UTF-8 text, RTF, HTML and a Windows
    bitmap. The server says what it takes (after each SetEncodings); we answer with
    what we take: every format, every action, and nothing unasked (every size 0, as
    the text recommends), so the server tells us what its clipboard holds
    (`Event::ClipboardFormats`) and the data comes when asked for
    (`clipboard_request`, `Event::Clipboard`). The other way: `clipboard_offer`,
    `Event::ClipboardRequest`, `clipboard_provide`; a peek is answered from the last
    offer. Only formats and actions the server said it takes go out. Text is LF and
    no NUL on our side, CR LF and a NUL on the wire. Data is one zlib stream a
    message, read only as far as its lengths say, 16 MiB a format at most (more is
    read past and reported, not kept). A message before the server said what it takes,
    one with two things to do, or one with bytes where none belong is refused. A
    positive length stays the Latin-1 text of the RFC.
  - **The table of what the server confirmed** (`Connection::confirmed`): SetDesktopSize
    after an ExtendedDesktopSize rectangle came, scancodes after QEMU's rectangle, the
    clipboard's messages after the server's list of what it takes. Each of those
    messages checks the table first: unconfirmed, nothing is sent and the caller gets
    `Error::NotConfirmed`. What RFB hasn't (a desktop of no pixels, a screen outside
    it, a key without a scancode) isn't sent either: `Error::Ours`.
  - **The test server** has the extensions a test gives it: the pseudo-rectangles as
    steps of a script (both pointer shapes, a new size, a layout from each cause, the
    lights, the scancode confirmation, an update of 65535 rectangles ended by
    LastRect), screens reported with every whole picture, SetDesktopSize answered with
    any status, an Extended Clipboard that says what it takes. It holds the client to
    each extension's text and to its confirmation: SetDesktopSize, QEMU's key event
    or a clipboard message before the server confirmed it is a violation, as are a
    screen outside its desktop, a key with scancode 0, a format or an action the
    server didn't say it takes, data that isn't one zlib stream of lengths and bytes,
    text without CR LF or its NUL. Fourteen more faults: 52.
  - **Checked by:** 91 tests in the crate: each message and each shape byte for byte,
    then whole sessions (the pointer both ways with the lights and LastRect in one
    update; a size change in the middle of an update; screens reported, changed,
    refused with each status, changed by another client; the clipboard both ways,
    with what went out compared to the byte).
- **Step 5 is built:** the connection on a thread of its own, behind `remote::Backend`
  (`session.rs`, `transport.rs`), as the session controls RDP's.
  - **One thread** reads and writes. It waits for the socket and for the other
    threads' commands together (`poll` on the socket and on a wake-up pair; `libc` is
    the crate's one new dependency) and reads an update a rectangle at a time
    (`Connection::advance`), so input goes out between the rectangles of a long update.
    Under the parser sits a read buffer of 64 KiB that counts what came in, and above
    TLS one of 16 KiB, a record; what TLS or AES-EAX has decrypted already is read
    before any wait. `disconnect` ends the
    socket both ways, which ends a sign-in that waits and a read in the middle of a
    rectangle alike.
  - **What comes back** goes to a `Handler`, on that thread: the sign-in's questions,
    the desktop's size and name, frames, the screens, the pointer, the clipboard, the
    keyboard's lights, the bell, and the end with its reason.
  - **Pacing:** a whole update's frame must be acknowledged (`ack_frame`) before the
    next FramebufferUpdateRequest goes out, and none goes out while the picture isn't
    shown (`show_output`). Every update, asked for or not, is followed by one request
    (TigerVNC's unasked ones use up the request that was waiting).
  - **Keys:** where the server confirmed QEMU's key event a key goes by its scancode,
    with its keysym; elsewhere by its keysym; a key with neither is dropped. A release
    names the key as its press did. Characters without a key (`Unicode`) go as keysyms:
    Latin-1's own, 0x01000000 with the code point for the others, the halves of a
    UTF-16 pair joined. Pause is XK_Pause, scancode 0xc6.
  - **The mouse:** the three buttons, the wheel as a press and a release of buttons 4
    to 7 for each whole step, "back" as the eighth button; "forward" has no bit in
    RFB and is dropped. Relative moves are added to the last place.
  - **Locks:** RFB can't set one. Where the server reports its lights, a lock that
    differs from ours is pressed once; where it doesn't, nothing is known and nothing
    done.
  - **The clipboard** is in Windows' formats on the session's side, as RDP's is: text
    as CF_UNICODETEXT, HTML and RTF by their registered names, the bitmap as CF_DIBV5.
    Where the server takes "notify", ours is announced and each format it then wants
    is asked of the session; where it doesn't, the text is given as it is copied (a
    "provide" nobody asked for, up to the length the server says it takes; longer
    text, or a server without the extension, gets ClientCutText in Latin-1, up to a
    megabyte: libvncserver closes the connection of a client that sends more). A plain
    ServerCutText is "the clipboard holds text", kept for whoever asks; one too long
    to keep empties what was kept.
  - **The size:** `resize_desktop` is SetDesktopSize with one screen (the server's
    first, by its number), `send_layout` our monitors as its screens; neither is sent
    before the server has reported its screens, nor again once it said "prohibited".
    The size the desktop has is asked for only while another is on its way.
  - **Capabilities** begin at none and grow with what the server confirms: `resize`
    and `monitors` (ExtendedDesktopSize seen, and not prohibited), `rich_clipboard`
    (the Extended Clipboard with a format beyond text). `Handler::capabilities` says
    when they change: with RDP they are known at the start, so V3's session must
    redraw what hangs on them.
  - **The counters:** bytes in, rectangles, the bytes of updates, the last encoding's
    name, and "TCP", "TLS" or "RSA-AES". RFB measures no round trip and no bandwidth:
    both stay 0.
  - **The end:** ours is `Local`, as is a question the user gave up; the server
    hanging up is `Server`, unexpected; anything else is the error's sentence.
  - **V1's guesses, checked:**
    - `Stats` fits as it is.
    - `InputEvent::Key` needed the keysym, as guessed: it has one now (0 where it
      isn't known). RDP ignores it, and the session sends 0 until V3 gives it the
      layout's.
    - `FileCopy`, `AudioOutput` and `Frame` have no use in RFB; they stay in `remote`
      for SPICE to confirm or send back.
    - The prompt's fifth kind: the crate asks through `Ask::credentials` whether a
      name is wanted with the password; V3 makes that the prompt's kind.
    - The capabilities' readers are V3's and V4's. Not guessed: that a module's
      capabilities change while it runs (above).
  - **Checked by:** 18 more tests, 109 in the crate (779 in all): the buffer and the
    wait on their own; then whole sessions against the strict server with a handler
    that records: requests counted against acknowledgements and while hidden, every
    kind of input compared to the message the server read, the clipboard three ways
    (text alone, the extension with and without "notify"), sizes asked, coalesced,
    refused and dropped, pointer shapes made and freed, each way a session ends,
    `disconnect` during a sign-in that waits and in the middle of a rectangle, and a
    session inside TLS.
- **Step 6 is built:** the recorded streams, the tool that records them, and the fuzz
  targets. With it V2's six steps are done.
  - **A session read from memory** (`replay.rs`, behind the test server's feature):
    `replay(bytes, options)` runs the crate against a server's side of a session, with
    what we write thrown away, and draws it. A recording is checked by its desktop's
    size, its count of updates and the SHA-256 of the picture at its end.
  - **The recorder** is the probe: `--record FILE` keeps every byte it reads (the
    parser reads a field at a time, so a session that falls silent between two
    messages leaves a file that ends there) and prints the file's line for the list.
    A session inside TLS or RSA-AES can't be replayed, its keys being new each time:
    the recordings sign in with VNC authentication or not at all.
  - **Nine recorded streams** (`crates/rfb/tests/streams`, 544 KB, listed in
    `streams.txt`), made by `scripts/rfb-record.sh` from Xvnc 1.13.1 and x11vnc
    0.9.16 on a display of 320×240: a plaid root that changes colour twice while the
    session runs, a window of text, a small fractal. Xvnc through Tight (with the
    pointer's shape, a size of our asking and LastRect), ZRLE, Hextile, RRE, and JPEG
    inside Tight; x11vnc (libvncserver's encoders, signed in to with VNC
    authentication) through ZRLE (the pointer as pixels and a mask), Hextile, RRE,
    and Tight with the display's own change of size. A recording is kept only if its
    picture at the end is the one a new Raw connection then reads (x11vnc, which looks
    at the screen from time to time, was once a change behind), and the script stops
    if the machine's or the user's name is in a file. `cargo test` replays them all:
    a decoder that draws something else is caught where no VNC server runs.
  - **Bytes gone wrong, in `cargo test`:** fixed dice spoil a strict-server session
    that has one of everything, and the smaller recordings (a byte changed, a piece
    gone, said twice or made up, the end come early), and dice alone go to each
    decoder and extension by its name, plain and inside zlib: some twenty thousand
    sessions in two seconds, each of which must end in a picture or an error, with
    every drawing step inside the surface. None panicked.
  - **Fourteen fuzz targets** (`crates/rfb/fuzz`, run by `scripts/rfb-fuzz.sh`): a
    package of its own for `cargo fuzz` (nightly Rust, libFuzzer), outside the
    workspace, so the project's builds never see it. A whole session from the
    server's first byte (seeded with the recorded streams), the messages after a
    given handshake, one rectangle each of RRE, Hextile, ZRLE, Tight and TightPNG,
    the pointer both ways, the screens, a message of the Extended Clipboard; and
    three that put the fuzzer's bytes inside zlib (ZRLE's tiles, Tight's filtered
    pixels, the clipboard's data), since a fuzzer finds its way by what each byte
    reaches and rarely through a compressor's own format first (the plain ZRLE
    target kept 18 inputs in 20 seconds, the one with its tiles inside zlib 604 in
    30). A finding is a panic, 20 seconds on one input, memory past 3 GiB, or a
    drawing step outside the surface. First run (2026-12-22): two minutes a target,
    25 million inputs in all, no finding.
  - **Not done:** recordings from wayvnc and QEMU (neither is installed), so TightPNG
    has none. The fuzzer is run by hand: it needs nightly Rust, which CI doesn't have.
    The whole-session target says no to a certificate or a key nobody vouches for, so
    what follows the server's key in RSA-AES, and everything inside TLS, isn't fuzzed
    (the bytes there are OpenSSL's to read first).
- **Checked against real servers (2026-12-22):** `scripts/rfb-servers.sh` starts
  TigerVNC's Xvnc (1.13.1) on a display of its own, with a still screen (a plaid root, a
  window with text, a fractal of many colours), and x11vnc (0.9.16, libvncserver's
  encoders) serving that same display; both on this machine alone. It drives them with
  the crate's probe (`examples/probe.rs`: sign in, draw in memory, print the picture's
  SHA-256, and what the extensions brought), and since step 5 with a session through
  the backend too (`examples/backend.rs`: frames acknowledged as they come, and a
  list of things to do). 121 checks, all passing, and nothing in the crate had to
  change for them:
  - **Encodings:** Raw, RRE, Hextile, ZRLE and Tight each give the same picture, from
    both servers; through JPEG the picture is near the exact one (a mean difference of
    0.1 of 255 from Xvnc, which sends the exact pixels after, and 1.6 from x11vnc).
  - **Sign-ins (Xvnc):** VNC authentication, VeNCrypt's X509Vnc and X509None, RA2 and
    RA2ne sign in; a wrong password is refused with the server's words in each; an
    unknown certificate or RSA key is shown and not taken unless accepted; with the
    certificate's authority among our roots nobody is asked. x11vnc: VNC
    authentication.
  - **Input (Xvnc):** a click and a key arrive at an X client as sent.
  - **The pointer:** Xvnc sends its shape with alpha once the pointer is where we put
    it, and before that an empty one (it draws the pointer itself for as long as
    another hand moves it); x11vnc sends pixels and a mask. With `Options::cursor`
    off none comes.
  - **The size:** both report their screens with the first picture. Xvnc takes our
    SetDesktopSize (the X display has the size after) and says "prohibited" where its
    settings forbid it; a change made on the server (`xrandr`) arrives from both, and
    the picture after it is the one a new connection reads.
  - **Keys and lights (Xvnc):** scancode 0x1e with no keysym arrives as the key A, and
    0xe0 0x4d as the right arrow; Caps Lock by scancode turns the light on, a new
    connection is told so at its start, and off again.
  - **The clipboard (Xvnc):** text an X client copies is announced, asked for and
    read (Unicode, two lines); text we offer is asked for when an X client pastes,
    and arrives.
  - **LastRect:** every update Xvnc sends us now ends that way.
  - **The session behind `remote::Backend` (step 5):** its picture is the
    connection's, from both servers and inside TLS. Keys by scancode and keysym,
    characters without a key ("é", "€"), a click and a step of the wheel arrive at an
    X client (x11vnc: by keysym). Our Caps Lock is set on Xvnc and taken off again,
    by its lights. With the screen changing twenty times a second no update comes
    while the picture is hidden, and one at the most while a frame isn't acknowledged;
    they come again after. Our size is taken, or prohibited, and then the capability
    is gone. The clipboard goes both ways as Windows' text. The sign-in's question
    reaches the handler; a certificate nobody accepts and a wrong password end the
    session in words.
  - **Seen on the way:** TigerVNC as it comes (its own list of types, no certificate)
    gets VNC authentication inside VeNCrypt from us, not encrypted, where its own
    viewer takes TLSVnc: TLS with no certificate. The plan has the X509 types only;
    whether to take the TLS types too (encrypted against listening, not against a
    server in the middle, and to be shown so) is asked of the user (answered
    2026-12-22: yes; built at the end of V3). A server that
    offers RA2_256 alone is refused with what it offers.
  - **Not checked there:** Diffie-Hellman authentication (type 30: macOS's server),
    Plain (it signs in to the machine's own accounts), TightPNG (QEMU, noVNC's
    servers), Tight's gradient filter (neither server sends it), a JPEG picture of
    grey alone; DesktopSize on its own (both servers have the extended one), more
    than one screen (and so `send_layout`), the clipboard's RTF, HTML and bitmap
    (TigerVNC has text alone), QEMU's own server. x11vnc's clipboard: it has the
    extension without "notify", but on this display it neither announced what an X
    client copied nor set the selection from text it was given, and its own selection
    debugging stayed silent; giving text without "notify" is checked against the
    strict server alone.
- **Decided on the way:**
  - The crate blocks on `Read` and gives events one at a time; its thread, and sending
    from other threads, came with step 5. One thread, not a reader and a writer: a TLS
    stream can't be read and written from two threads without a lock, and a lock held
    by a reader that waits would hold the input back. So the one thread waits for the
    socket and the commands together, and reads in steps. A write still blocks it: a
    server that stops reading while we send holds the session until `disconnect` ends
    the socket. And the stream must be one descriptor, to wait on and to end
    (`AsFd`): a TCP socket is one; an SSH child's two pipes, when they come, get a
    socket pair in between.
  - A frame's id is our own count: RFB has none. Acknowledging it is what lets the next
    FramebufferUpdateRequest go out.
  - Zero padding, a true-colour format and each encoding once are our rules, stricter
    than the RFC; the test server holds the client to them and says which are ours.
  - **VMware's cursor encoding is left out** (step 4). Its text doesn't say whether the
    colours of its alpha shape are multiplied by the alpha, and a guess would be
    undocumented behaviour; the servers we check against send Cursor With Alpha or
    Cursor. It can follow in V6 with a VMware server to read it from.
  - What a pseudo-rectangle brings is handed out before its update's frame: the
    pointer's shape or a layout comes first, then the picture that goes with it.
  - **Seen from TigerVNC, for step 5:** unless started with `RawKeyboard`, it goes by
    the keysym of QEMU's key event and ignores the scancode, so the keysym is always
    sent with it; it answers SetDesktopSize with an update nobody asked for (reason
    "server" first, then ours); a pointer theme's turning "watch" is a new shape many
    times a second.
  - **Seen while checking step 5:** TigerVNC takes nothing of the clipboard unasked
    (its limit is 0 bytes) and x11vnc up to 1 MiB of text; an SDL window that had the
    keyboard keeps it from the grave (the script hands it back before it types).

### V3. VNC sessions (weight 3)

- `rustytsc-session -- file.rustytsc` (its `rustytsc protocol` key says VNC), or a
  `vnc://host:port` address. One binary: the windows, compositor, bar, full screen, tabs, keyring and prompts are shared,
  and FreeRDP still loads only for RDP.
- Keys: the QEMU extended key event (scancodes, layout independent) when the server
  offers it, else keysyms, with the usual modifier care (AltGr, dead keys).
- The window's size and monitors, as "Several monitors, per protocol" says: our layout
  sent through ExtendedDesktopSize where the server takes it; each remote screen on a
  picked local monitor where it only reports them; otherwise the picture scaled as smart
  sizing does (a fixed-size server is the usual VNC case). QEMU's heads as one session
  came in V6, after the pointer check (its step 7).
- Prompts: a new `AuthKind::Password` (no user name) for VNC authentication; the keyring's
  target becomes protocol, host and port.
- View only, and shared or exclusive (the ClientInit flag), as settings.

**Steps, each with every test passing** (commits on the branch v3-vnc-sessions; one merge
into main when V3 is complete, on the user's go, as V1 and V2 were):
1. The protocol's name: `Protocol::Vnc`, the `rustytsc protocol` key, `vnc://host:port`
   (RFC 7869; port 5900 where none is given) in the file's address and `/v:`. The
   session's start in two: what every protocol shares, and each module's own start (RDP's
   is FreeRDP's settings, its check and the bridge). Nothing connects to a VNC server yet.
2. The crate connects by itself: `rfb::Session::connect` resolves the name, tries each
   address and signs in on the session's thread, so `disconnect` ends a connection that
   is still being made.
3. A VNC desktop in the session's window: the glue (`session/src/vnc.rs`) turns the
   crate's calls into the session's events (the picture's steps for the GPU, pointer
   shapes, the clipboard, the end), capabilities that change while the session runs, the
   mouse, the statistics.
4. Signing in: the prompt's kinds (a password alone, a name and a password), in the
   app's dialog and on the terminal; the keyring's target with protocol and port; a
   certificate that doesn't verify and an RSA key nothing vouches for, each asked once
   and remembered where the user says so; the notice for a session that isn't encrypted;
   a password the server turns down asked again, on a new connection.
5. Keys: the layout's keysyms from our window and from the app's tab (`hostproto`'s key
   message gains one), beside the scancode the QEMU extension takes; AltGr, dead keys
   and the lock keys.
6. The window's size and monitors, as the list above says: resizing follows the server's
   answer (a capability that comes during the session), our layout where it is taken,
   scaling where the desktop is fixed.
7. Settings the session reads (`vnc view only`, `vnc shared`, `vnc allow none`, the
   quality, the cursor: their catalog rows are V4's), `--check` and `--forget` for a VNC
   connection, the consent question for a file from elsewhere, and the picture without a
   GPU (the same steps run on the shared desktop's pixels).

**How V3 is checked**, cheapest first:
- **Unit tests** for what can be decided without a server: addresses and the protocol's
  key, the glue's conversions, the keyring's names, the keysym chosen for a key. The
  picture without a GPU is run over V2's nine recorded streams and must end on the same
  hash as the crate's own canvas.
- **The crate's tests** against the strict server for what step 2 adds (a name that
  doesn't resolve, a port nobody listens on, a connection given up while it is made).
- **A flagged trace:** `--debug=vnc` prints the sign-in's outcome, what the server
  confirmed and each capability as it comes, so a live run's log says what happened.
- **A smoke script,** `scripts/vnc-smoke.sh`, grown with each step from 3 on: the real
  session on the headless desktop against TigerVNC's `Xvnc` on this machine, its window's
  pixels compared to what the server shows and its input read back on the server. It runs
  by hand until V5 puts Xvnc on CI's runner.
- **Live cases** against servers that can't run here are V5's.

**Progress** (2026-12-22, on the branch v3-vnc-sessions):

- **Step 1 is built:** a connection names its protocol, and the session starts each
  with its own module.
  - **The name:** `rustytsc protocol:s:vnc` in the file, or an address that begins
    with `vnc://` (in the file or after `/v:`). The key wins over the address; a file
    with neither is RDP's, as every `.rdp` file is. A key that names a protocol this
    rustytsc doesn't have is refused, so a file from a later rustytsc never connects
    as RDP (`--check` says so too). The key has no catalog row yet: the dialog's
    Protocol row is V4's.
  - **The address** (`Protocol::target`): `host`, `host:port`, `[v6]:port`, port 5900
    where none is given; `server port` replaces it, as for RDP. The number after the
    colon is a port, as RFC 7869 says, not a display number as some viewers read it.
    RFC 7869's user name, password and parameters aren't read: an address with them
    is refused as unreadable, before any question (a password in a file's address
    would be used without one). RDP's alternate address is RDP's alone.
  - **The start, in two** (`session/src/module.rs`): `trait Module` is a connection
    ready to start (its host and port, the layout it starts with, `start`). RDP's is
    in `bridge.rs` with FreeRDP's settings, which moved there from `main.rs`; VNC's
    is `vnc.rs`, which so far reads the address and says that VNC connections aren't
    built yet. FreeRDP's library check, the drives of an untrusted file and RemoteApp
    are asked of the module, so a VNC file with RDP's keys starts none of them.
  - **Checked by:** 4 more tests, 787 in all: the key and the address in every
    combination, each address that reads and each that doesn't, both written back as
    read, what each module prepares from a file and `/v:`, and the interface test,
    which now knows VNC's names too. By hand: `--check`, a foreign protocol, an
    unreadable address, and a VNC start up to its refusal.
- **Step 2 is built:** `rfb::Session::connect(host, port, timeout, options, handler)`
  makes the connection on the session's own thread and returns at once, as `start`
  does with a stream someone else made.
  - **The way there** (`dial`): the name looked up, then each of its addresses tried
    in turn, for up to the timeout each; the first that answers is the connection,
    with Nagle's delay off (input is a few bytes at a time). `Handler::reached` says
    which address it was.
  - **Given up at any time:** neither a lookup nor a connect can be interrupted, so
    they run on a thread of their own and the session's thread waits for its word or
    for `disconnect`, whichever comes first; what a lookup brings after that is
    dropped. Commands asked meanwhile are kept and done once the session runs.
    `connect_by` takes the caller's own way to the server in place of `dial` (the
    tests' today; V7's tunnel through SSH would be one).
  - **In words:** "the name … couldn't be looked up (…)", and "no connection to …,
    port …: nothing listens there", "no answer in 10 seconds" or "no route to it from
    here", with how many addresses were tried when there were several. The name is
    the file's: it is shown without its control characters.
  - **Checked by:** 4 more tests in the crate (117; 791 in all): a session by the
    name `localhost` against the strict server on a port of its own; a port nobody
    listens on and a name that is none, each by its sentence; a connection that never
    arrives given up, with the end told within two seconds; a pointer move asked while
    connecting, read by the server afterwards. The `backend` example connects this
    way now, so `scripts/rfb-servers.sh` runs it against both real servers.
- **Step 3 is built:** a VNC desktop shows in the session's window, and its mouse and
  clipboard work.
  - **The glue** (`session/src/vnc.rs`) is the crate's handler, on the connection's
    thread: the picture's steps go to the Wayland thread through the same bounded
    queue as RDP's graphics pipeline, pointer shapes through the same cache, the
    clipboard as the same events, the end as its reason. Those three were the bridge's
    own code; they are shared now (`Shared::queue_frame`, `cursor::Shapes`,
    `ClipEvent::of`), so RDP runs the same lines as before from one place.
  - **Capabilities that come later:** a new `Event::Capabilities`. A VNC session
    starts with the picture, the keyboard and the mouse, and learns the rest from the
    server (TigerVNC: a new size and several monitors, a moment after the sign-in).
  - **A desktop that isn't ours to size** is stretched to the window, as smart sizing
    does: the window code did that already for a connection that can't resize.
  - **Settings read so far:** `vnc shared` (on) and `vnc allow none` (off, and only
    from a file of one's own or `--set`: a file from elsewhere doesn't get to say that
    no sign-in will do). The connect timeout is 10 seconds an address.
  - **`--debug=vnc`** traces the address reached, what the server asks for, the
    desktop's size and name, each capability as it comes, the server's screens and the
    clipboard's traffic.
  - **Not yet:** the sign-in asks no one (the runner's password alone: step 4); keys
    don't arrive at TigerVNC, which takes the QEMU key message but, unless started
    with `RawKeyboard`, acts on its keysym alone, and the session sends none until
    step 5 (found by the smoke script, from the server's log: "Key pressed: 0x0 /
    0x1e"); a session without the GPU renderer is refused (step 7).
  - **Checked by:** 3 more tests (794 in all): the shapes' cache, the file's VNC
    settings, the trace's words. And `scripts/vnc-smoke.sh`, new: the real session on
    the headless desktop against Xvnc with a password, 17 checks: the sign-in and the
    trace; the desktop's colour over the window and a red rectangle where the server
    has it (the 800×600 desktop stretched to the 1600×1000 window); a click read back
    on the server at the place clicked, pressed and released; text copied on the
    server pasted here, and text copied here pasted on the server (asked for when
    pasted, not before); the window closed (exit 0); the server gone (the session
    ends by itself); a port nobody listens on (exit 1, with its sentence). RDP's 18
    smoke scripts pass on steps 1 to 3 (`scripts/smoke.sh --jobs 4`, 18 of 18).
- **Step 4 is built:** signing in.
  - **A password alone:** a new kind of question (`AuthKind::Password`): the app's
    dialog ("Enter the password", one field) and the terminal ask for no user name.
    Where a server wants a name too (VeNCrypt's Plain, RA2 with a name, macOS), the
    usual question is asked, with `--user` or the file's `username` offered, and what
    is typed goes whole: a VNC server has no domains.
  - **A password the server turns down is asked for again**, up to three sign-ins in
    all. RFB has no second try on a connection, so the crate makes a new one
    (`Ask::again`, for a session that made its own connection), and every question
    of the sign-in comes again on it; a certificate or key accepted on the first
    isn't asked about twice. A password from the runner's pipe is the only one it
    has: its refusal ends the session, with the server's words.
  - **The keyring** keeps a VNC password per host and port (kind `vnc`, host
    `name:5901`): each port of a machine is a desktop with a password of its own, and
    none of them is RDP's entry for the host. Saved once the server took it, used
    once, then asked for; `/prompt` asks anyway and `/public` keeps off it.
  - **A certificate that doesn't verify, a key nothing vouches for:** shown and asked
    about, as RDP's certificates are (the key in a dialog and a question of its own,
    with its size and both fingerprints, to compare with what the server shows).
    "Always" remembers it in `rustytsc/servers` in the settings folder (protocol,
    host and port, certificate or key, SHA-256; mode 0600; not with `/public`): the
    same one isn't asked about again, another one at that place is asked about with
    a warning and the fingerprint that was remembered. `--cert-fingerprint` names the
    only ones to take, certificates and keys alike, and then nobody is asked; a
    server that shows neither is refused with it. A server known by a certificate
    that shows a key, or the other way round, has changed too, and one that shows
    neither any more is asked about before anything goes on.
  - **A password nobody typed for this connection** (saved, held for the session, the
    first screen's) goes out where the connection isn't encrypted, or the server
    doesn't show who it is, only once the user goes on with that for this server:
    by typing a password there (for that session only: having it remembered accepts
    nothing for the next one, which asks before it sends it), or by a yes to a question of
    its own ("Connection not protected"), whose "always" is kept in
    `rustytsc/servers` (`unprotected`, with what is lacking). A server that lacks
    more than was accepted is asked about again, and so is one that this session
    reached with more. The app asks before it gives a password from its directory
    over such a connection, unless the session says that the user goes on with it
    already; its "don't ask me again" is kept by the session in the same list, so
    each server is accepted once, in whichever question came first.
  - **A session that isn't encrypted says so.** The crate tells its caller as soon as
    the security type is settled, before any password is asked for
    (`Ask::unencrypted`: None, VNC authentication, RA2ne, Diffie-Hellman
    authentication, and VeNCrypt's types without TLS). The session says it in the
    log, in the password's question (the dialog with the yellow sign) and in the
    window: its title starts with "Not encrypted", and the bar adds it to the name.
  - **The prompt protocol is version 2** (`promptproto`): the password kind, the
    "not encrypted" flag on the credentials' question, and the key's question,
    answered as a certificate's is. The app and the session are built together; one
    of the old version is refused at its first line, as before. (Version 3 adds the
    question about a connection that isn't protected, and to the credentials'
    whether the user goes on with one already.)
  - **Checked by:** 13 more tests (807 in all): the crate's two (what is said to
    leave a session unencrypted, before any password, and a refusal of it; a sign-in
    turned down tried again on new connections, not tried again where nobody says
    so, and given up at the second question), the protocol's lines, the dialogs'
    words, the keyring's names, the list of servers, and the sign-in's answers
    through a stand-in for the app. `scripts/vnc-smoke.sh` has 58 checks now, all
    against Xvnc: a wrong password from the pipe (exit 1, not tried again); on a
    terminal, a wrong one and then the right one (two connections, the second
    question saying why, no user name asked for, the password saved for
    `127.0.0.1:5978` and no password in the log); the next session signed in from
    the keyring with nobody to ask; `/public` keeping off it; a self-signed
    certificate refused with nobody to ask, refused beside `--cert-fingerprint` of
    another, taken with the right one and nothing kept, shown on a terminal and
    remembered, not asked about after, asked about with the warning once the server
    has another; an RA2 key refused, shown with both fingerprints, accepted once and
    not remembered. Nothing says "not encrypted" inside TLS or RSA-AES.
  - **Left for later steps:** the manager's own accounts given to a VNC connection
    and the Protocol row are V4's; `--forget` and `--check` for VNC are step 7's.
    VeNCrypt's TLS types without a certificate (TLSVnc and the like) stay out until
    the user says whether to take them (taken at the end of V3, below).
- **Step 5 is built:** keys.
  - **Each key says what it types here.** A press carries the keysym the local layout
    gives the key as it stands (its level and group: Shift, AltGr, another layout; a
    dead key as the dead key it is, not composed), beside its scancode. From our
    window that is the compositor's keymap; from the app's tab it is GDK's value,
    in `hostproto`'s key message (version 9). RDP goes by the place and ignores it.
    The crate sends the QEMU message (place and name) where the server takes it and
    the name alone otherwise, so TigerVNC, which acts on names, types what the local
    keyboard would. A dead key and its letter become the accented letter in the
    remote program, as they would on its own keyboard.
  - **A release, a repeat and a key pressed again are the key as it was pressed**,
    whatever the layout says by then. A modifier held when the window got the
    keyboard, which was never pressed here, is named by its place (not the right
    Alt: only the layout knows whether that is AltGr). Ctrl+Alt+Del from the bar
    names its three keys.
  - **Lock keys:** RFB has no message that sets a lock, so the server's is turned
    with its key. Pressing Caps Lock here sends the key, and then our new lock state;
    the crate counts the key as the turn it is, so the state that follows presses
    nothing more. Without that, the two cancelled out wherever the server reports
    its lights. A lock that differs when the window gets the keyboard is still
    pressed once.
  - **Checked by:** 1 more test (808 in all), the lock keys (a press, a repeat, a
    layout with another key at Caps Lock's place, a key pressed again without a
    name, a modifier named by its place, a letter without a name dropped), and the
    tab's message on the wire in the tests there were. `scripts/vnc-smoke.sh` has 68 checks: xev on the
    remote desktop sees `a`, `B` with Shift, Ctrl and `c`; from a second keyboard
    with the US international layout (`VK_SYMBOLS`, new in the test keyboard)
    `dead_acute` then `e`, of which xev's input method makes `eacute`, and AltGr
    with 5 as `EuroSign`; Caps Lock turns the server's lock on once and off once
    (`xset q`), and the letter after each is `A`, then `a`.
  - **Left for later:** the tab's keysyms reach a VNC session once the app starts
    one (V4); until then they are checked on the wire and through RDP's smoke tests,
    which pass with the wider message (18 of 18, `scripts/smoke.sh --jobs 4`).
  - **What the run taught:** the first run of RDP's smoke tests failed in a script
    that starts the app, which was an older build than the session: each refused the
    other's protocol version, rightly. `scripts/smoke.sh` now builds the programs
    before it runs anything (`--no-build`, and `--ci`, leave that out), and lists
    `vnc-smoke.sh` among the scripts CI doesn't run yet, with the reason.
- **Step 6, the window's size and monitors, is built:**
  - **Resizing follows the server's answer.** A VNC server says whether its desktop
    takes a size with its first picture, not before; it may also refuse the first
    size asked for. The session keeps what the settings ask (dynamic resolution, no
    smart sizing; in a tab, the scaling the app's menu chose) apart from what the
    connection can do just now, and puts the two together each time the capability
    changes: the desktop follows the window or the tab from the moment the server
    says it can, and is scaled to its view before that and after a refusal. The app
    is told both ways, so its menu offers "resize" only while it works.
  - **The size at the start.** The window opens at the desktop's own size (within the
    screen), and nothing is asked of the server: a desktop someone else may be
    looking at isn't resized by connecting to it. A size asked for by name (`/w:` and
    `/h:`, or the file's `desktopwidth` and `desktopheight`) is the window's first,
    where its size is ours to choose, and is asked of the server once it takes one.
    A window the compositor sizes (tiled, maximized, full screen) is the size to
    follow, as with RDP.
  - **A server that takes no size** (most do not; TigerVNC with
    `AcceptSetDesktopSize=0`): asked once, it says no, the crate stops asking and the
    desktop is scaled. The trace says each of these in words (`--debug=vnc`).
  - **Checked by:** 2 more tests (810 in all): which window takes a start size, and
    the server's word on its screens. `scripts/vnc-smoke.sh` has 91 checks: its first
    server takes no size, so the picture, the pointer and the keys are checked
    through the scaling, with the refusal said once and not asked again; a second
    server takes them: the desktop becomes the tiled window's 1600x1000 and is shown
    pixel for pixel; a floating window with no size asked for takes the desktop's
    800x600 and asks nothing, then the desktop follows the window to 900x700, to the
    output's size in full screen, and back; a file asking for 1024x640 gets that
    window and that desktop; in a tab (`hostprobe`, the test host, which now sends
    keys too) the desktop follows the tab's two sizes, the app is told "scaled" and
    then "resizes", and the tab's keys arrive as what they type (the E key typed as
    `eacute`): step 5's keysyms from the app's side, end to end. RDP's 18 smoke
    scripts pass: the resize path is shared.
  - **Several monitors, a server that takes a layout.** Like the size, the server
    says so with its first picture. The layout made before connecting is no part of
    a VNC connection's start, so it is set aside; once the server says it takes one,
    our monitors' layout is asked of it (one screen for each monitor, where the
    monitor lies), and it is in force, a full-screen window on each monitor, when
    the server has said yes and the desktop has that size, in whichever order the
    two arrive. Monitors added or removed are followed as with RDP.
  - **A desktop that isn't ours to lay out** (the server says no, takes no layout
    any more, or never says it takes one, a second after signing in): nothing is
    asked of it again, and our monitors show it as it is. With "use multimon", each
    of the screens the server tells of goes full screen on one of our monitors, in
    reading order on the monitors chosen in their order, scaled where the sizes
    differ; a screen more than there are monitors isn't shown. With "span
    monitors", the whole picture is cut over the monitors as they lie beside each
    other. Where there is nothing to spread (one screen, or none told of; one
    monitor), one window shows the desktop and the log says why; a monitor coming
    back is followed. The layout module's `Layout` describes both cases (which part
    of the picture each output shows), so the windows, the pointer and the picture
    go the way they do for RDP: `Plan.fixed` only says that nothing is sent.
  - **Checked by:** 4 more tests (814 in all): a fixed desktop's screens one to a
    monitor (order, the monitors picked, more screens than monitors), nothing to
    spread, the picture spanned, and a frame that says it draws the whole desktop.
    `scripts/vnc-smoke.sh` has 119 checks, the new ones on two outputs: Xvnc takes
    our layout (its desktop becomes 2880x1000, `xrandr` on it shows our two
    screens, each monitor shows its own, a click on the second arrives on the second
    screen); `tests/smoke/rfb-fixed.py`, a small scripted server whose two screens
    nobody may change, is asked once and says no, each of its screens shows on one
    monitor at twice its size, a click arrives where its screen has it, the second
    output unplugged leaves one window and plugged back two; spanning cuts its
    picture in two halves. RDP's 18 smoke scripts pass again.
  - **What the runs taught:**
    - **A desktop of one colour was held for two seconds after every new size.**
      The session keeps the old picture until about the whole desktop is drawn again,
      and counts a large plain fill as a placeholder, which it is for RDP. A VNC
      server answers a new size with the whole desktop, mostly its plain background
      on a test server. A frame now says when it draws the whole desktop
      (`GfxFrame.whole`, set by the RFB crate from the area its rectangles cover);
      the smoke script checks the log line for it.
    - **A window resized just after another window drew showed a corner of its
      picture, stretched** (1 run in 8 with two monitors). Mesa, where it presents
      through shared memory (software rendering, WSLg), takes a surface's next buffer
      when a context switches to it, at the size it has then; our new size, given
      after the switch, waited for the frame after, and a still desktop has none. The
      size is now given before the switch (`Target::resize` in `render.rs`); 20 of
      20 runs right. This was in every multi-window path, RemoteApp too, where the
      next frame used to hide it.
    - **TigerVNC can't be told to refuse a layout while it runs** (`vncconfig -set
      AcceptSetDesktopSize=0` is refused), and started that way it has one screen
      for good. Hence the small scripted server; a real desktop with two monitors
      behind `x0vncserver` is a live case for V5.

- **Step 7, the settings, is built** (V3's last step):
  - **The file's keys the session reads** (no catalog rows yet: the dialog's are
    V4's; until then they are typed into the file or given with `--set`):
    - `vnc view only:i:1`: the session only looks. No key, pointer, size, layout or
      clipboard of ours is sent (the crate drops them: `rfb::Options::view_only`),
      while the server's picture and clipboard still come. The window's title begins
      with "View only", and the bar says it: keys that do nothing would be a puzzle
      otherwise. The desktop is scaled to the window, as one that takes no size is.
    - `vnc shared:i:0`: the connection asks to be the only one (the ClientInit flag;
      what the server does to its other viewers is its own setting). On by default.
    - `vnc allow none:i:1`: a server that asks for no sign-in is connected to. Only a
      file of one's own may say it (step 4).
    - `vnc quality:i:0` to `9`: the picture as JPEG where the server chooses it, by
      that quality. Without the key every picture is the server's to the bit. (Since
      V6's step 2 the quality then follows the connection, and `10` is "to the bit".)
    - `vnc local cursor:i:0`: the server draws its pointer into the picture. By
      default the pointer's shape comes to us and is drawn here; looking only, the
      default is the other, since the pointer worth seeing is the remote one.
    - `redirectclipboard:i:0`, RDP's key, keeps the clipboards apart for VNC too
      (`rfb::Options::clipboard`): nothing is offered either way, and the server's
      text is dropped as it comes.
  - **`--check`** names a VNC connection as "host:port (VNC)" and lists, of what a
    file asks for, only what VNC has: the clipboard. RDP's keys in a VNC file (drives,
    a gateway, a RemoteApp, "no certificate check") are nothing it asks for
    (`trust::assess` goes by the file's protocol). The file's own settings get a line
    each: view only, not shared, and `vnc allow none`, a warning in a trusted file and
    "Ignored" in one from elsewhere.
  - **The question for a file from elsewhere** is the one every protocol has, with
    the clipboard its only choice. An answer kept ("don't ask again") is kept for
    `vnc://host:port`, a place of its own: an RDP file for the same computer and port
    still asks.
  - **`--forget`** removes the password kept for the VNC server and its port.
    Remembered certificates and keys (`rustytsc/servers`) stay.
  - **The picture without a GPU** (`--renderer=shm`, or no usable GPU): the crate's
    steps are run on the session's own copy of the desktop (`Desktop::draw`: one
    opaque surface as large as the desktop, pixels, fills and copies inside it) and
    shown as RDP's CPU-drawn picture is. Any other step is an error and the session
    ends as an RDP one does when its GPU is lost under the graphics pipeline.
  - **Checked by:** 7 more tests (821 in all): looking only and a clipboard kept
    apart against the crate's test server (what the server received is compared);
    the nine recorded streams drawn by `Desktop::draw` end on the same pixels as the
    crate's canvas; the steps one by one, and those only the GPU draws; the file's
    keys; `--check`'s lines; a VNC file's place. And 32 more smoke checks (151): a
    click and a key in a view-only window reach nothing on the server, a resized
    window asks no size, the server's copy pastes here and ours stays here; a
    quality, the server's pointer in the picture; without the GPU the picture, a
    click and a new size; `--check`, the question on a terminal, `--forget` and the
    session after it with no password. RDP's 18 smoke scripts pass again.
  - **Not checked:** JPEG rectangles in a session's picture (the test desktop is
    plain colours, which TigerVNC sends as solid fills at any quality; the crate's
    recorded streams and `scripts/rfb-servers.sh` hold the decoder); a tab of the
    app without the GPU.
- **TLS without a certificate is taken** (the user's decision, 2026-12-22; after
  step 7, before the merge):
  - **What:** VeNCrypt's TLSVnc, TLSPlain and TLSNone run the session inside TLS with
    an anonymous key exchange. Nobody who only listens can read it; nothing says who
    the server is, so whoever takes its place can read and change everything.
    TigerVNC offers TLSVnc by itself where it has no certificate, and QEMU does
    without one configured: such servers got VNC authentication with nothing
    encrypted from us before.
  - **Order** within VeNCrypt: the X509 types, then TLSVnc (the password is proved,
    not sent), TLSPlain (the name and the password are sent, and whoever stands in
    for the server has them), TLSNone only where `vnc allow none` allows a
    connection without a sign-in, then VNC authentication and None as they are.
  - **How** (`Stream::start_tls_unchecked`): TLS 1.2 only, the last version with
    such an exchange; the anonymous suites with AES alone. OpenSSL leaves these out
    above its security level 0, which is set for this one handshake, and with it
    goes OpenSSL's own floor for the key exchange: a Diffie-Hellman key under 2048
    bits is refused by us, before anything is sent. This needs OpenSSL 3
    (`SSL_get_peer_tmp_key`), which every package we build has.
  - **What the user is told** (`Ask::unchecked`, before any password is asked for):
    a line in the log, and above the password's fields in the app's dialog (with
    the warning sign) and on the terminal: "This connection is encrypted, but the
    server doesn't show who it is. Someone on the network who takes its place can
    read, and change, what you see and type." The prompt's message carries one of
    three words for it (`promptproto::Privacy`: private, unchecked, plain) where it
    had a flag. The window's title isn't marked: "Not encrypted" would be wrong.
  - **Checked by:** 2 more tests (823): each of the three types signs in against
    the test server and is said once, a user who doesn't want it ends before the
    type is taken, TLSNone needs the setting; a 1024-bit key, a server that can't
    start TLS, one that sends something else and one that has a certificate after
    all end before any password. 8 more smoke checks (159): Xvnc with TLSVnc beside
    VNC authentication, the picture and a click inside TLS, the log's line and the
    question on a terminal. `scripts/rfb-servers.sh` (121): TigerVNC's own list now
    signs in as "TLSVnc (258), encrypted".
  - **Not checked:** QEMU's server (not installed); the dialog's line in a real GTK
    run.

### V4. Connections: catalog, directory, app (weight 3)

All of it as "One user interface for every protocol" says.
- **Catalog:** the shared rows gain VNC in `protocols`; VNC's own rows (`vnc security`,
  quality and compression, view only, shared, cursor, encodings), each with its tip and,
  where it weakens security, its risk entry.
- **Directory:** a `protocol` setting per connection (RDP by default); a group can set the
  protocol its new connections take. The format version goes up, so an older rustytsc
  refuses the file instead of opening a VNC connection as RDP.
- **Files:** `.rustytsc` files; imports from TigerVNC and RealVNC `.vnc` files and from
  Remmina's `.remmina` (RDP and VNC both: the likeliest migration); export with a
  password as today.
- **App:** the Protocol row, `vnc://` in "Computer", the protocol label in the manager.
  The command line takes `rustytsc file.rustytsc`, `rustytsc file.vnc` (an import) and
  `rustytsc vnc://host:5901`.

**Steps, each with every test passing** (commits on the branch v4-vnc-connections; one
merge into main when V4 is complete, on the user's go):
1. What the rows need from the crate and the session: which sign-ins a connection takes
   (`vnc security`: any, only encrypted, only with a server that shows who it is), the
   compression level, the encoding asked for first. `vnc quality` gets a value that
   means "no JPEG", so its row has a default; looking only, the pointer is the server's.
2. The catalog: the "Protocol" row, VNC's own rows with their tips and risks, VNC added
   to the shared rows the session already reads for it, `--check`'s lines, and the
   wiki's generated tables with a "Protocols" column.
3. The dialog: the Protocol row redraws the pages, `vnc://` typed in "Computer" picks
   VNC, Save As writes `.rustytsc` for what isn't RDP, Open reads it.
4. The directory: a connection's protocol is its own (never inherited: moving it changes
   nothing), a group's is what its new connections start with; the file's format number
   goes up only when a connection isn't RDP; the manager's label and search, `--list`.
5. Imports: TigerVNC's and RealVNC's `.vnc`, Remmina's `.remmina` (RDP and VNC), in the
   manager's Import, `--import` and Open.
6. The command line and the desktop: `rustytsc vnc://host:5901`, `rustytsc
   file.rustytsc`, `rustytsc file.vnc`; the MIME type and the desktop entry, in every
   package.
7. The app's sessions: a VNC connection in a tab and in a window of its own, the bar's
   menu by what the connection can do, the prompts; then the docs and the wiki.

**How V4 is checked**, cheapest first:
- **Unit tests** for all that is decided without a window: the catalog's rules (every
  row of a protocol has a tip; a row never depends on one its protocol doesn't show),
  the dialog's model (which rows and pages a protocol shows, the Protocol row and the
  address kept in step), the directory's format and inheritance, each import against
  files written by the programs themselves.
- **The crate's tests** against the strict server for step 1's options.
- **The smoke scripts:** the launcher's (the dialog and the manager on the headless
  desktop, with their test names) gains the Protocol row, a VNC entry and its label,
  and a connection started from the app (a tab, a window, the prompt) against Xvnc
  (skipped where there is none: CI's runner, until V5).
- **Live cases** are V5's.

**Progress** (2026-12-22; merged the same day as 1.2.0, a new feature): the seven steps are built.

- **Step 1, the crate and the session:** `vnc security` (0 any, 1 encrypted, 2 with a
  server that shows who it is: the crate's `Require`), `vnc compression` and `vnc
  encoding`; `vnc quality` 10 is the exact picture, so the row has a default; a session
  that only looks leaves the pointer to the server.
- **Step 2, the catalog:** the "Protocol" row (`rustytsc protocol`, its own widget, never
  inherited), VNC's eight rows with a tip each and a risk for the two that weaken
  security, VNC on the 22 shared rows the session reads for it, and a "Protocols" column
  in the wiki's generated tables.
- **Step 3, the dialog:** the pages are redrawn for the protocol chosen (a row shows if
  its protocol is the connection's; a page with none is hidden); `vnc://host` typed in
  "Computer" chooses VNC and stays chosen; the recent computers keep a VNC one as
  `vnc://host`; Save As writes `.rustytsc` for what isn't RDP and refuses `.rdp` for it.
  - **Decided:** an `.rdp` file never holds another protocol's connection (mstsc and
    other clients would try it as RDP); the other protocol's settings stay in the file
    when the protocol is changed, and the session drops them (`module::config`).
- **Step 4, the directory:** a connection's protocol is its own (`resolve::protocol`:
  its key, else its address's scheme, else RDP), a group's is what its new connections
  start as (`Directory::add_new`). A group's settings for another protocol don't reach
  a connection's session or exported file; its editor still gets them all. The file's
  format number is 3 only while an entry names another protocol than RDP, so an older
  rustytsc refuses that directory and still opens every other. The manager's tree has
  a label for each connection's protocol (searched too), the details a "Protocol" row,
  `--list` the address as `vnc://host`, and "Save as .rdp File…" is "Save as a File…".
- **Step 5, other programs' files** (`rdpfile::foreign`): a VNC viewer's `.vnc`
  (TigerVNC's own format, and the sectioned one of TightVNC, UltraVNC and RealVNC) and
  Remmina's `.remmina` (RDP and VNC; any other protocol is refused by name), in Open,
  the manager's imports, `--import` and `rustytsc FILE`.
  - **Never brought over:** a password, a proxy or repeater, an SSH tunnel, "ignore the
    certificate". What was left out is said when the file is opened and written in the
    imported connection's notes.
  - **Their file is never written:** opened, it is a new connection without a path.
  - **Decided:** `host:N` with N under 100 is a display (port 5900 + N), as the viewers
    read it; `host::port` is a port; an all-hex host before `::` is an IPv6 address.
- **Step 6, the command line and the desktop:** `rustytsc vnc://host[:port]` connects
  to what the link names; a `file://` link is the file it names; `rustytsc FILE` takes a
  `.rustytsc` file as an `.rdp` one and another program's file as a private copy of
  what was read of it, which the session asks about first. The desktop entry runs
  `rustytsc %u` and takes `application/x-rustytsc` (glob `*.rustytsc`, in the MIME
  package every package installs) and `x-scheme-handler/vnc`.
  - **A link asks first** (`Action::Link`, `connect_link`): the desktop entry takes
    `vnc://` links, and a link can come from a web page. So it is taken as a
    connection file of one line from elsewhere: the session asks "Connect to …?"
    before it connects, the clipboard stays off unless allowed there, and none of the
    dialog's last settings come along (they could allow a server without a sign-in).
    `/v:vnc://host` is the user's own command and asks nothing. A link goes alone:
    with a file, `/edit`, `/v:` or a directory option it is refused.
  - **Not registered:** `.vnc` and `.remmina` as file types of ours. They are other
    programs' types; rustytsc opens them when asked, and doesn't become their default.
- **Step 7, the app's sessions:**
  - **The password:** a saved account answers a server's question for its password
    alone (`AuthKind::answers`), as it answers the one for an account.
  - **A group's account is for its protocol's connections** (`resolve::credentials`):
    a connection takes its own account, else the nearest group's that has one and is of
    the connection's protocol. A Windows account's password never goes to a VNC server,
    which may protect it less (VNC authentication, not encrypted). The editor names the
    group by the same rule; an imported directory keeps accounts by it too.
  - **What the session says of itself** (`hostproto` 10, `ToApp::Marks`): "Not
    encrypted" and "View only" start the title of the app's own session window, as they
    start the session's; a tab has a warning sign with why for the first and the words
    for the second.
  - **The menu by what the connection can do** was V3's (the scaling choices follow
    `Capabilities`); nothing else in it is one protocol's.
- **Checked by:** 851 unit tests (28 more than V3's 823): the catalog's rules, the
  dialog's model, the directory's format, inheritance and accounts, each import (one
  against a file TigerVNC 1.13.1's viewer wrote here), the command line's links, the
  titles. `scripts/launcher-smoke.sh`, four new cases, 268 checks in all:
  V1 (the dialog: `vnc://`, Save As, the recent computers), V2 (two protocols in one
  directory, the imports, a `.vnc` opened in the dialog), V3 (the command line), V4
  (TigerVNC's Xvnc from the app: the password asked in the app, the desktop in a tab,
  then the directory's password and the window's title; skipped without Xvnc, as on
  CI's runner until V5). `scripts/vnc-smoke.sh` (159 checks) and `scripts/rfb-servers.sh` (121),
  both by hand.
- **Not checked:** RealVNC's `.vnc` format against a file its viewer wrote (its help
  site refused us; the reader goes by its parameter names) and TightVNC's and
  UltraVNC's `[connection]` keys against their source; the desktop entry opening a
  `vnc://` link or a `.rustytsc` file from a file manager (the command line it runs
  is checked); a tab's warning sign and tooltip beyond one picture; the live cases,
  which are V5's.

### V5. Tests, smoke and docs (weight 1)

- **Smoke in CI:** `scripts/vnc-smoke.sh` on the runner, as the RDP smoke scripts run on
  rt-server: Xvnc with a test client that draws known patterns, checked by pixel
  (`tests/smoke/pix.py`); each security type, resize through ExtendedDesktopSize, the
  clipboard both ways, keys through both key events, the cursor, a server that ends the
  session.
- **Live cases:** new cases in `tests/live/cases.toml`, LIVE-TESTS.md and
  LIVE-TEST-GROUPS.md, `livetest` generating `.vnc` cases, against servers CI can't run:
  macOS Screen Sharing, RealVNC Server, TightVNC and UltraVNC on Windows,
  gnome-remote-desktop, QEMU and Proxmox consoles.
- **Docs:** README's first line and features, wiki pages ("VNC Connections" and the VNC
  options pages, generated from the catalog as the RDP ones are), Roadmap, PLAN.md and
  STATUS.md.

**Steps**, each a commit on the branch `v5-vnc-tests` with every test passing; one merge
at the end, a patch (tests and docs: nothing new for the user to do):

1. **The VNC scripts in the list and in CI.** `scripts/vnc-smoke.sh` (the session
   against Xvnc) and `scripts/rfb-servers.sh` (the crate's probe against Xvnc and x11vnc)
   join `scripts/smoke.sh`'s list as a shard of their own, `vnc`, a sixth job of CI's
   smoke matrix; the runner gets TigerVNC, x11vnc and the X programs the scripts draw
   and listen with. What a script skips for want of a server fails on the runner
   instead (`SMOKE_REQUIRE_XVNC`, `SMOKE_REQUIRE_X11VNC`, `SMOKE_REQUIRE_GI`, as
   `SMOKE_REQUIRE_GPU` does for the RDP scripts): a runner that lost a package must not
   pass by checking nothing. The launcher's script, whose case V4 starts an Xvnc, is
   held to the same. `smoke.sh --check` counts a VNC server's display as the port it is
   (5900 + N), so two scripts side by side never share one.
2. **What the session's script didn't check, of this phase's list.** Keys through the
   second key event (QEMU's, by scancode: a server that takes them gets the key that was
   pressed, whatever our layout makes of it, and one that doesn't gets the letter), and
   the pointer in the server's shape, drawn here (in a picture taken with the pointer,
   and absent from the server's picture). The rest of the list was already there:
   each way to sign in that Xvnc has, sizes through ExtendedDesktopSize, the clipboard
   both ways, a server that goes away.
3. **Live cases.** `livetest` learns that a case has a protocol: a VNC case's file is a
   `.rustytsc` one (what the app writes for VNC since V4, not `.vnc`: that is other
   viewers' format, which a case imports), for a VNC server the runner asks for apart
   from the RDP computer, with what it is (macOS Screen Sharing, RealVNC, TightVNC,
   UltraVNC, gnome-remote-desktop, QEMU, Proxmox, another), so a case for one kind is
   skipped on the others. The server's name, account and password are kept out of the
   results as the RDP computer's are. The cases: `tests/live/cases.toml`, LIVE-TESTS.md
   and the group guide. One case needs no one and runs in CI with the other unattended
   ones: a VNC case against an Xvnc the runner starts, so the runner's own VNC path is
   checked on every push.
4. **Docs.** README's first line and features, the package's description, the wiki
   (VNC Connections, the options pages, Roadmap, Development for the new shard and the
   live cases), PLAN.md, STATUS.md.

**How V5 is checked**, cheapest first:
- **`scripts/smoke.sh --check`** (in CI's test job): the list, CI's matrix and the ports
  agree.
- **Unit tests** in `livetest`: every case's file parses back, a VNC case's with its
  protocol and address; the group guide lists every case; a VNC server's name and
  account never reach the results.
- **The scripts themselves**, here with `--ci` (the requirements of CI, on a machine that
  has the servers) and then on the runner, before the merge: CI runs for main alone, so
  a run on the branch is started by hand (workflow_dispatch), and what the runner shows
  that this machine didn't is fixed on the branch.
- **Live cases** need the servers and someone there: none is run in this phase unless a
  server is at hand; the runner's path is checked by the unattended case.

**Progress** (2026-12-22; merged the same day as 1.2.1, a patch: nothing new for the user): the four steps are built.

- **Step 1, the list and CI:** a sixth shard, `vnc`, with both scripts; the runner gets
  `tigervnc-standalone-server tigervnc-tools x11vnc xfonts-base x11-utils
  x11-xserver-utils gir1.2-gtk-4.0 ffmpeg`. `SMOKE_REQUIRE_XVNC`, `_X11VNC`, `_GI` and
  `_FFMPEG` turn a skip into a failure, in `vnc-smoke.sh`, `rfb-servers.sh`, the
  launcher's case V4 and the live runner. `rfb-servers.sh` writes PASS, FAIL and SKIP
  lines as the other scripts do, so the table counts them.
- **Step 2, the two checks:** a French keyboard's "a" on the key where the server has
  its "q", against a server that goes by what a key types and against Xvnc with
  RawKeyboard, which goes by the key; the pointer's shape arriving, seen where our
  pointer is, changing with the server's, and gone from the picture once ours is out of
  the window. 174 checks (159 before).
  - **Found:** a picture of a headless output has our pointer in it whatever grim is
    told, and Xvnc's desktop has no pointer until a program gives its root window one.
    Two older checks passed for nothing because of the two together; they are replaced.
    `pix.py differs` compares a box of two pictures.
- **Step 3, live cases:** `protocol = "vnc"` on a case or a session; `.rustytsc` files
  with the protocol's key and no gateway; the VNC server asked for apart, with its kind
  (`requires = ["vnc-apple"]` and the like: `cases::VNC_KINDS`); `<vnc-server>` and
  `<vnc-user>` in the results; a wrong password with its wrong part first (VNC reads
  eight characters). V1 to V22, in 17 groups (V23 came with V6). `test_server` with the protocol is an Xvnc
  the runner starts on 127.0.0.1:5975 (V1, unattended).
  - **Decided:** the cases' files are `.rustytsc`, not `.vnc` as this phase's first
    words had it: `.vnc` is other viewers' format (V15 imports one), and V4 made
    `.rustytsc` ours.
  - **Decided:** a QEMU display and a Proxmox console are one kind (`qemu`): Proxmox's
    is QEMU's, reached directly (`args: -vnc`), not through its web proxy.
- **Step 4, docs:** README (first lines, features, status), the packages' summaries,
  STATUS.md, LIVE-TESTS.md and the group guide, SMOKE-PLAN.md; the wiki's VNC
  Connections ("Which servers"), Roadmap and Development. The options pages didn't
  change: the catalog is V4's.

**Checked by:** 853 unit tests and clippy; `scripts/smoke.sh --jobs 4`, all 20 scripts (vnc 174 checks, rfb-servers 121, launcher 268, the 35 unattended live cases); each VNC script
with the servers hidden; a CI run on the branch, started by hand: all its jobs, after
two fixes it asked for (`cargo.sh` run with `bash`; the launcher's R15 at either width
of the dialog: STATUS.md). **Not checked:** V2 to V22 against their servers.

### V6. Ahead of the others (weight 3)

The rest of "VNC: what we add", each a patch merge with its smoke check and its
comparison figures:
- Tight's JPEG converted on the GPU; H.264 (encoding 50) on NVDEC or VA-API; the sharp
  scaling filter.
- Pacing over Fence and ContinuousUpdates; quality and compression following the measured
  link.
- Relative mouse (QEMU pointer motion change), back and forward buttons, smooth scrolling
  summed into steps.
- QEMU's heads as one session (one connection per head, one pointer), once a probe
  against QEMU shows where each head's absolute pointer lands in the guest.
- QEMU's audio through `crates/audio`.
- The keepalive and auto-reconnect.
- `scripts/compare-vnc.sh` and the wiki's figures.

**Steps, each a branch and a patch merge of its own, every test passing** (ordered by
what builds on what: the measured link first, the figures last):
1. **Pacing over Fence and ContinuousUpdates**, and the trip there and back measured.
   *Merged 2026-12-22 as 1.2.3: see Progress.*
2. **Quality and compression following the link:** the bandwidth measured from how the
   updates arrive, the levels sent again with SetEncodings when the link changes, the
   file's settings as the ceiling. Checked against the strict server (the levels it is
   sent as its link is slowed) and against Xvnc through a slowed loopback.
   *Merged 2026-12-23 as 1.2.4: see Progress.*
3. **The keepalive and auto-reconnect:** a fence when nothing came for a few seconds; no
   answer, and the link is dead; then the session's reconnect, as RDP's, the same
   desktop coming back. Checked by a server that goes silent, and by Xvnc stopped and
   started under a session (`scripts/vnc-smoke.sh`).
   *Merged 2026-12-23 as 1.2.7: see Progress.*
4. **Input:** the forward button (extended mouse buttons), and the relative mouse with
   the pointer locked (QEMU pointer motion change). Smooth scrolling is summed into
   whole steps already (V2). Checked against the strict server; the relative mouse
   against QEMU where there is one, else by a live case.
   *Merged 2026-12-23 as 1.2.8: see Progress.*
5. **Graphics:** Tight's JPEG decoded to YUV and converted on the GPU; Open H.264
   (encoding 50) through `crates/media`; the sharp filter for a scaled desktop.
   Checked by pictures against the CPU's (the encodings' checks, with a tolerance for
   JPEG), recorded streams, and frame times.
   *Merged 2026-12-23 as 1.2.9: see Progress.*
6. **QEMU's audio** through `crates/audio`. Checked against the strict server playing a
   tone into the test sink; against QEMU by a live case.
   *Merged 2026-12-23 as 1.2.10: see Progress.*
7. **QEMU's heads as one session**, after the probe of where each head's pointer lands.
   *Merged 2026-12-23 as 1.2.11: see Progress.*
8. **`scripts/compare-vnc.sh`** and the wiki's figures, for each line above that says
   "better".
   *Merged 2026-12-23 as 1.2.12: see Progress. V6 is done.*

**Progress**
- **Step 1, pacing** (2026-12-22, merged as 1.2.3; branch v6-pacing, deleted):
  - **In the crate:** ClientFence and ServerFence (type 248), EnableContinuousUpdates
    and EndOfContinuousUpdates (150), their pseudo-encodings (-312, -313) asked for
    always, and `Confirmed::fence` and `continuous`, which each send checks.
  - **A fence of the server's** that asks for an answer gets it as it is read: the same
    bytes, and of its flags the three that have a meaning (BlockBefore, BlockAfter,
    SyncNext). Messages are read and done one at a time in order, so each of the three
    holds without more. One that asks for none is an event: the answer to ours.
  - **Updates as they come** are switched on, for the whole desktop, as soon as the
    server has said it has them, and again with the new size when the desktop's
    changes (with a request for all of the new picture, which a server answers either
    way). No incremental request goes out while they are on: a server only ignores it.
  - **Held to what is shown:** past three frames not on screen yet (`AHEAD`), nothing
    more is read. The server's fences then wait for their answers and its writes fill
    the connection, so it slows down by its own congestion control, as on a slow link.
    A frame nobody acknowledges for a second is taken as shown, so the picture can't
    stop for good. Off screen the updates are switched off; back on screen, on again.
  - **The trip there and back:** a fence of ours with BlockBefore, once a second at the
    most and only while updates come, timed to its answer less the time we left the
    server unread; smoothed as TCP smooths its own (an eighth of each new one). It is
    the statistics' "round trip", which VNC sessions showed as "not measured".
  - **Decided on the way:**
    - The texts differ on when EndOfContinuousUpdates comes (the message's own section
      says when they are switched on, the client message's when they are switched
      off). The first one confirms the extension; after that we go by what we asked
      for last, and read the message for what it is.
    - Continuous updates don't need fences by the text, so they are used with a server
      that has them alone. TigerVNC wants a client to have named both, which we do.
    - The strict server holds a client to more than the text: an enable flag of 0 or 1,
      an area inside the desktop, no incremental request while updates come unasked,
      no fence flag without a meaning. It says which rules are ours.
  - **Checked:** 857 unit tests (the crate's 133: the messages byte for byte, each rule
    of the strict server broken once by hand, the connection and the session against
    it) and clippy; `scripts/rfb-servers.sh`'s new case `pacing` against Xvnc (its
    fences and continuous updates confirmed, our fence answered, 11 updates of a
    changing screen with no request, the session held to four frames in 1.2 s while
    none is acknowledged and 40 or so once they are, a round trip measured, the picture
    that came unasked the same as one asked for whole); `scripts/vnc-smoke.sh` (175
    checks, one new: the trace's word on updates that come unasked); x11vnc, which has
    neither, as before. **Not checked:** a link that is really slow (step 2 brings the
    slowed loopback), and servers other than TigerVNC that have the extensions
    (TurboVNC; live case V23).
- **Step 2, quality following the link** (2026-12-23, merged as 1.2.4; branch v6-quality, deleted):
  - **The setting:** "Picture quality" has a first choice, "Automatic" (`vnc
    quality:i:11`, and what a file without the key gets). "Exact" (10) and the JPEG
    qualities (0 to 9) stay as chosen: the plan's "setting as a ceiling" became this,
    since a ceiling of "exact" is the automatic choice, and whoever picks a quality
    wants that one. A compression level in the file stays too.
  - **Six rungs** (`rfb::follow`): exact; JPEG 8; JPEG 6; JPEG 4, 2 and 0 with
    compression 6 (against TigerVNC that level takes a fifth off what isn't JPEG, the
    levels above it little more, and ZRLE ignores it). Sent again with SetEncodings
    when they change, with everything else as it was.
  - **Measured:** how long each update takes to arrive, as the time waited for its
    bytes once the first has come. Our own work on it doesn't count, nor the wait for
    it to begin. Only updates of 16 kB or more say that a link is slow, never the whole
    picture we asked for ourselves, nor what the server made before it heard of a
    change (a fence of ours behind the SetEncodings says when that is over; without
    fences, one update is let pass).
  - **Down** when the slowest update of a second took more than 80 ms, to the rung on
    which it would have come within 40. A step down is a trial: if the next updates
    don't arrive sooner for their pixels, it is taken back and none is tried for a
    minute (a server that makes nothing of the levels, or is slow by itself).
  - **Up** when every update of a window would have come within 30 ms on a better
    rung, three windows on end, going by all of an update's time. Where it is our own
    work that takes the time and only the wait allows it, one rung is tried after four
    times as many windows. A step up that had to be taken back soon doubles the count,
    to 48. With a step up the whole picture is asked for again, so a rung is gone up to
    only where that picture would come within half a second.
  - **The link's speed** (the statistics' "link"): that of the updates we mostly waited
    for; raised by an update that came whole after the socket was found empty, which
    says the link is no slower. `--debug=vnc` has a line for each change, with why.
  - **Found by the live runs, and now tests:**
    - The first rule for a step up went by the wait alone. Where we are the slow ones
      (a debug build) the bytes are there as we come for them, and the quality went
      straight back up and down again.
    - The relay let a twentieth of a second's bytes through at once after a pause, so
      middling updates seemed to arrive in no time. It now makes up for its own late
      sleeps only.
    - TigerVNC repairs, exact, what it sent as JPEG and stands still. Those repairs
      weigh what they did before: alone they said that a step down had brought nothing
      (a minute of exact pictures at four a second through 4 Mbit/s), and then took
      the quality from JPEG 4 to JPEG 0, which makes none of them lighter. A trial is
      judged on all the updates for their pixels, and on a JPEG rung an update as heavy
      for its pixels as the exact ones were says nothing of the link, unless such
      updates have JPEG in them and bring most of the pixels two windows on end (a film
      after a page of text).
    - TigerVNC's pings before each update hid that the socket had been empty before
      it: the link's speed stayed at the slow link's after it had become a fast one.
  - **Checked:** 875 unit tests (the crate's 151: the rules a window at a time, the
    levels the strict server is sent as its link slows and recovers, with fences and
    without, twelve times on end under full CPU load) and clippy;
    `scripts/rfb-servers.sh`'s case `quality` against Xvnc playing a moving picture
    (directly it stays exact; through the relay "slow" at 4 Mbit/s it goes down to
    JPEG 4 and the speed shown is within 4 % of the relay's; a link that becomes a fast
    one takes it up again, to exact); `scripts/vnc-smoke.sh` with the session itself
    (179 checks, four new). By hand, a release build against Xvnc at 1024×768 with a
    640×480 picture at 15 a second: 30 Mbit/s stays at JPEG 8, 8 Mbit/s at JPEG 0,
    2 Mbit/s that becomes 100 goes JPEG 0, JPEG 8, exact within seconds, and nothing
    changes on a direct connection.
  - **Not checked:** a link that is slow by itself (the relay is steady and loses
    nothing; live case V24), and servers other than TigerVNC.
- **Step 3, the keepalive and auto-reconnect** (2026-12-23, merged as 1.2.7; branch
  v6-reconnect, deleted):
  - **A dead link** (`rfb::Keepalive`, on in every session): when nothing came for
    three seconds, a server that has fences is sent one; six more seconds of nothing
    and the connection is given up (`Error::Silent`). Nine seconds, as RDP's TCP
    timeout. Any byte is a sign of life, so a busy link is never asked. A read or a
    write that stops in the middle of a message has the same nine seconds (the
    socket's own timeouts, set once the session runs; the handshake has longer ones,
    `rfb::Patience`: thirty seconds for the server's first word, then three minutes for
    each thing it says, since a server may wait for its local user during the
    sign-in), and so has the rest of an update from a server without
    fences. Between updates such a server can only be watched by TCP's own keepalive
    (probes after three seconds of nothing, the connection dropped after nine
    without an answer), which every connection we make has.
  - **Brought back** (`rfb::Reconnect`): a session whose connection broke or went
    silent connects again and signs in again: at once, then every three seconds (as
    RDP), 20 times unless the file says otherwise. The count begins anew once it is
    back with a picture and has stayed for three seconds. A server reached again has ten seconds for its first word, so a machine
    that takes connections and says nothing doesn't hold an attempt for ever.
  - **Not a session the server closed.** RFB has no word for why a server ends: an
    orderly close is a logout, a server stopped, a viewer who asked to be alone, an
    idle limit. Connecting again would sign in to a new desktop, or take the place
    back from whoever took it. So only a broken or silent connection is made again
    (RDP reconnects after a network break too, not after a logoff); a write of ours
    that fails on a connection the server had closed counts as the server's close.
  - **The sign-in** on the new connection is with the password that signed the
    session in, which the session doesn't keep: the keyring holds it for the
    session's length, in memory, and gives it up when the session has ended (see
    "After 1.2.7" below; 1.2.7 as merged kept it in the session's own memory). A
    saved password is read from the keyring again. Nobody is asked, unless neither
    can be (`/public`, no keyring) or the server turns it down: then the user is
    asked as on a first connection, three times at the most. A certificate or key
    accepted before isn't asked about again.
  - **What is carried over:** whether the picture is on screen, the pointer shapes'
    numbers, what the connection can do (told again only if the first update says
    otherwise). What isn't: input and clipboard requests made of the old connection
    (typed at a still picture, they aren't replayed), and the picture, which comes
    whole again at the server's size.
  - **Told as RDP's:** the app gets the same two events (the notice "Reconnecting to
    …" with the attempt's number over the last picture, the launcher's status), the
    log the same two lines, `reconnecting: attempt 1 of 20` and `reconnected`, with
    the reason before the first.
  - **The settings are RDP's two**, now shown for VNC connections as well:
    "Reconnect if the connection is dropped" (`autoreconnection enabled`) and
    "Reconnect attempts" (`autoreconnect max retries`). The keepalive has none.
  - **For the live tests,** `--test-drop=silent:N` puts a socket on which nothing
    ever comes in the connection's place (`tcp:N` shuts it down, which reads as the
    server's own close and ends a VNC session). A socket filter that drops every
    packet would have left the server waiting too, but this kernel refuses one on a
    TCP socket.
  - **Found on the way:** a server without fences that stopped in the middle of an
    update was waited for without a limit, and a write that failed on a connection
    the server had just closed was taken for a broken link.
  - **Checked:** 889 unit tests and clippy; the crate's 163 eight times on end
    under full CPU load (twelve new: the socket's options, a closed connection told
    from a reset one, and the session against strict servers that go silent, answer,
    stop in the middle of an update, close, come back, refuse the second sign-in,
    and never come back). `scripts/rfb-servers.sh`'s case `reconnect` (146
    checks in all): Xvnc stopped under the crate's session is given up and found
    again at the first attempt with the screen's picture, a quiet one that answers is
    left alone, one that ends has ended the session. `scripts/vnc-smoke.sh` (190
    checks, eleven new): the same under the app's session, with the notice in the
    picture, the second sign-in unasked, and a click on the new connection. Live
    cases V26 and V27 on the runner's own Xvnc (`scripts/live-smoke.sh`). The whole
    suite, `scripts/smoke.sh --jobs 4`: all 20 scripts pass, twice.
  - **Not checked:** a real network that goes away (live case V25: by hand), a
    connection that TCP's keepalive alone gives up (it needs packets dropped, which
    needs root here: only that the options are set is tested), and servers other
    than TigerVNC.
  - **After 1.2.7: no password in a session's memory** (merged 2026-12-23 as 1.2.8,
    with step 4; the branch vnc-reconnect-keyring, deleted; the user's rule, and
    for RDP too). The two together: 895 unit tests, 200 checks in
    `scripts/vnc-smoke.sh`, all 20 smoke scripts, the branch's CI run. A
    password's place is the keyring. What a session needs a second time, to sign in
    again when its connection broke, it gets from there.
    - **Held for the session's length.** What signed a session in and isn't a saved
      password (typed, a PIN, the test runner's) is put in the keyring's "session"
      collection once the connection is up: the one a Secret Service keeps in
      memory and never writes to disk, under a name of the session's own (a random
      one: two sandboxes count their processes alike), so no other session finds
      it and no search for a saved password does. It is removed when the session
      has ended, and when the server turns it down. A session that is killed
      leaves it in the keyring's memory: its name says which process it is of, and
      the next session that holds one removes those whose process is gone.
    - **A reconnect** signs in with what is held, else with the saved password
      read again, and asks only where neither can be: `/public` (which keeps off
      the keyring), no keyring, or one without such a collection (the log says so
      at sign-in). Asked again, the log says why.
    - **VNC:** the session's sign-in keeps nothing between two connections. The
      crate asks its caller on every connection, and a sign-in turned down on one
      that brings a session back is the caller's to answer (`Ask::again`), as on
      the first: before, it ended the session.
    - **RDP:** FreeRDP kept the passwords in its settings for the session, and
      signed in again from them. Once a connection is up (and after each
      reconnect) they are taken out of both sets of settings it has, the working
      one and the one it goes back to (`freerdp_persist_credentials`); FreeRDP
      wipes a string it frees. Without them it asks our callback on a reconnect
      (read in its source: `nla_client_setup_identity`, `utils_authenticate`,
      `utils_authenticate_gateway`), which answers as above. Each attempt's
      requests are counted from none: they were counted for the whole session.
      A smart card's PIN is held beside a password, each given only where it is
      asked for. A security key's PIN, which a program on the remote computer asks
      for whenever it uses the key, is never held, and no longer counted with the
      sign-in's requests (the third ended the session as too many failed attempts).
      Credentials the server turns down on a reconnect end it, as before (FreeRDP
      doesn't try them twice: that only locks the account sooner).
    - **Not reached in RDP:** FreeRDP's own NLA object keeps the identity it
      signed in with until the connection is taken down (no public call frees it:
      that takes a change to FreeRDP, which we build unpatched). And a system
      FreeRDP before 3.12 has no call for the second set of settings: there
      nothing changes.
    - **The unit tests use no keyring** any more: a developer's own was read by
      them before. What a session holds goes to a list there.
    - **Checked:** 892 unit tests and clippy (new: a held password is its
      session's own and goes with it; the VNC sign-in and the RDP one, each
      through sign-in, reconnects, a refusal on the way back, the end, and
      `/public`; the crate's session asked again, given another password, and
      ended by a caller with none). `scripts/vnc-smoke.sh` (197 checks, seven
      new): back with the held password, one held in the keyring while the session
      runs and none after it, a saved one read again, and with `/public` asked
      again on a terminal. `scripts/reconnect-smoke.sh` (34 checks, four new): an
      RDP session against the NLA test server signs in again with what is held,
      nobody asked; one set held, none after. Live cases V26 and V27
      (`scripts/live-smoke.sh`). The keyring is asked by `tests/smoke/held.py`.
    - **In the Flatpak it was on disk to 1.8.2** (found 2026-12-28): where the desktop
      has the Secret portal, libsecret's secret_password_* keeps everything in a file
      of the sandbox's, whatever the collection. The held password goes to the Secret
      Service itself since (secret_service_*). STATUS.md has the whole of it.
    - **KWallet** (6.24, tried 2026-12-28) has no "session" collection: it refuses,
      nothing is written, and the user is asked again.
    - **Not checked:** KeePassXC (whether it has the collection), the question in the app's own window during a reconnect (the
      terminal's is), a real Windows server and a gateway after this change (live
      cases A15, A24, A30, K13), and a smart card's or a security key's PIN with
      real hardware (unit tests only).
- **Step 4, input** (merged 2026-12-23 as 1.2.8; the branch v6-input, deleted):
  - **The forward button** ("ExtendedMouseButtons", -316, TigerVNC's from 1.15 on):
    once the server has confirmed it, "back" and "forward" go in PointerEvent's
    second mask, the first one's top bit marking the longer message; an event with
    neither held is the short message, which says so. Without the confirmation the
    top bit is "back", as RFC 6143 has it, and "forward" is sent nowhere.
  - **The top bit before the first update** isn't set at all. A server that has the
    second mask reads that bit as the marker from our SetEncodings on, not from its
    own confirmation, and would take the next message's first byte for a mask; it
    confirms "as soon as possible", which is its first update. Nobody clicks before
    the first picture, so nothing is lost. The strict server holds a client to this.
  - **A mouse that takes motion** ("QEMU Pointer Motion Change", -257): QEMU says
    whether its guest's mouse takes the pointer's place (a tablet) or how far it
    moved (a PS/2 or USB mouse), and may change its word at any time. To the second
    kind the session sends how far our pointer moved over the window, 0x7fff being
    none, and a locked pointer's motion as it is (Ctrl+Alt+M, the app's relative
    mouse mode, as for RDP); buttons and the wheel go with no motion. A kind that is
    neither of the two ends the session as a protocol error.
  - **Told once:** the session's log says when the remote computer's mouse takes
    motion, and that Ctrl+Alt+M locks the pointer to it. The pointer isn't locked
    for the user: a click that takes the pointer away is for them to ask for.
  - **Found on the way:** TigerVNC 1.13.1 (this machine's, and Ubuntu 24.04's) takes
    seven buttons. "Back", which the RFC gives the eighth bit, has never reached it:
    a raw PointerEvent with that bit gives no X event there, where those for buttons
    1, 3 and 7 do.
  - **Checked:** 892 unit tests and clippy. The crate's 165: both extensions against
    the strict server, at the connection (what is sent before any update, after one
    without the confirmation, after it; motion, its limits, a place refused; the
    kind said twice, and changed back) and in a session (the two buttons alone and
    together, a move with both held; motion from our pointer, from a locked one, the
    wheel; back to a place). The strict server's own rules, each broken once by hand.
    `scripts/vnc-smoke.sh` (193 checks, three new): the two side buttons pressed in
    the app's session, by the server's version (nothing arrives on 1.13, buttons 8
    and 9 from 1.15 on), and the left button after them. The whole suite,
    `scripts/smoke.sh --jobs 4`: all 20 scripts pass.
  - **Not checked:** a server that has the second mask (TigerVNC 1.15 or later:
    live case V28), and QEMU (none on this machine: live case V29). With QEMU's
    relative mouse and a guest that draws its pointer through the "Cursor" encoding,
    nothing says where that pointer is, so a locked pointer may show none; a guest
    with a tablet, which is what QEMU's manuals advise, has no such trouble.
- **Step 5, graphics** (merged 2026-12-23 as 1.2.9; the branch v6-graphics, deleted):
  - **JPEG on the GPU** (built). A JPEG picture in a Tight or TightPNG rectangle goes
    to the GPU as its own planes: the brightness of every pixel, and the two colour
    planes as the picture holds them, whole or halved across, down or both (4:4:4,
    4:2:2, 4:4:0, 4:2:0). The decoder (zune-jpeg's raw output) stops after the
    inverse transform; filling in the colours between two samples and the matrix are
    the GPU's, in one pass per picture (`GfxOp::UploadPlanes`, `Planes` in
    `crates/remote`; the pass in the session's compositor). Not the pass RDP's H.264
    uses, as the table above had it: that one is FreeRDP's arithmetic to the bit, its
    weights are video's (BT.709), and it takes colours for every pixel only; JPEG's
    are BT.601's over the whole range, and its colours come halved.
  - **The same arithmetic on the CPU** (`Planes::to_bgra`), for the tests and for a
    session without a GPU, which doesn't ask for planes (`rfb::Options::planes`, set
    by the session where it draws with the GPU) and gets pixels as before. A picture
    of brightness alone, of another kind of halving, or larger than 8 megapixels is
    decoded to pixels too.
  - **Measured** (a 1920×1080 picture, this machine, the best of thirty): decoded to
    pixels 1.5 ms, to planes 0.9 ms where the colours are halved both ways (and 3.1 MB
    handed to the GPU where 8.3 MB were); 2.0 ms and 1.7 ms where they are whole (6.2
    MB for 8.3). A throwaway program around the decoder alone: step 8's script is
    where such figures get a home.
  - **Found on the way:** a JPEG picture of brightness alone ended the session as a
    protocol error ("Unimplemented colorspace mapping from Luma to BGRA", since V2):
    the decoder makes no colours of one. Now decoded as grey. TigerVNC sends none
    unless asked to; TurboVNC can.
  - **Checked, for JPEG:** unit tests and clippy. New: the planes' sizes and what isn't a
    picture's planes; JPEG's weights against JFIF's formulas, every value within a
    rounding; a colour between two samples; the decoder's planes made pixels against
    the decoder's own pixels, within one, for the three kinds and an odd size; what
    has no such planes (grey, another size, half a picture); Tight hands on planes
    only where asked; the connection's JPEG test both ways; planes on the CPU's
    desktop. The fuzzer's entry reads half its inputs each way. `scripts/vnc-smoke.sh`
    (twelve checks): at quality 2 and 5 a GPU session gets TigerVNC's JPEG
    as planes (4:2:0 and 4:2:2, with 4:4:4 for small rectangles), a session with
    `--renderer=shm` gets pixels, and the two pictures of a still test card are the
    same within 8 of 255 for 99.9 % of the pixels (all of them, in the runs so far;
    the server encodes anew for each session).
  - **Open H.264** (encoding 50; built). The RFB crate reads its rectangles as the
    text has them: a length, flags and whole frames; a context for each rectangle's
    place and size, 64 at most (the one longest without a frame gives way to a new
    one), reset by the flags, one or all; a length of 0 is a message for the context
    alone. The crate has no decoder: its caller brings one (`rfb::video::Video`, in
    `Options::video`), and the encoding is asked for only where there is one. The
    session's is `crates/media`'s, RDP's: VA-API, NVDEC or software. Every frame of a
    rectangle is decoded, the last one shown, cut to the rectangle where the frame is
    larger (frames come in sixteens). With a GPU it goes there as its planes, like a
    JPEG (`Colours::Video`: BT.601 or BT.709, video's range or the whole one, as the
    stream says; BT.601 in video's range where it says nothing, as TigerVNC's viewer
    takes it; the colours stand on the left one of their two pixels, as H.264 has
    them). Without one, the same arithmetic on the CPU.
  - **Asked for after Tight** with "Encoding" on "Automatic": a server that has both
    and goes by our order keeps to Tight, which is exact. "Encoding" has a new choice,
    "H.264" (`vnc encoding:s:h264`), which asks for it first: wayvnc (and what else is
    built on neatvnc) takes the first of its own encodings in the viewer's order, so
    that is the way to get H.264 from it.
  - **Limits of our own**, where the text has none: a rectangle's data is at most four
    bytes for each of its pixels, or 1 MiB (more is a protocol error), and all the
    contexts' pictures together at most twice the largest desktop.
  - **A frame that can't be decoded** (or a frame after one, until a key frame) isn't
    drawn; the log says so, and all of the picture is asked for again, which has
    a server start anew. While more comes that can't be decoded, that is done again
    every three seconds, three times in all; then H.264 isn't asked for any more on this
    connection. The text recommends ignoring it and waiting, and leaves it to the client.
  - **Checked, for H.264:** the contexts (found by place and size, the 65th, the two
    resets, the message without data, frames larger and smaller than the rectangle,
    the limits); the encoding asked for only with a decoder, and its place in the
    order; the session's decoder on a recorded stream (a key frame and one after it,
    two frames in one rectangle, a frame alone that depends on a lost one); the
    recorded sessions' dice and "one of everything" with H.264 among them; a fuzzer's
    entry (`scripts/rfb-fuzz.sh h264`: 558,341 inputs in 90 s, nothing found).
    `scripts/vnc-smoke.sh` (twenty checks): the strict test server plays a film
    (`cargo run -p rfb --features testserver --example film`: x264's frames, one and
    two to a rectangle, BT.601 and BT.709) to a session with a GPU and one without.
    Each picture is held against the film's last frame as `tests/smoke/yuv.py` makes
    it from the decoder's planes by the standards' own figures: every pixel within 2
    (within 1, measured; read by the wrong standard, 5 % of the pixels would still
    fit, by the wrong range 1 %). And against ffmpeg's own picture of it, loosely:
    ffmpeg puts the colours between their two pixels unless told where they stand.
  - **Not checked:** a real server that encodes H.264. None is on this machine
    (TigerVNC 1.13's server has no such encoder). Live case V30, for wayvnc.
  - **The sharp filter** (built). Where a desktop is drawn larger than it is (a server
    of a fixed size, smart sizing, the moments before a server follows a resize), each
    pixel drawn is the mean, by area, of the desktop's pixels under it: exact copies
    of them at two and three times the size, and between those sizes an edge at most
    one pixel wide. Plain bilinear filtering, as before, blurred every pixel into its
    neighbours. One function in the two shaders that draw a desktop (a window's, and
    the one that draws for the app's tabs): it moves the place the sampler reads to,
    so the GPU's own linear blend gives that mean, at no further cost. Shrinking is
    from mipmaps as before, and 1:1 an exact copy. RDP's desktops are drawn by the
    same shaders, so they have it too. RemoteApp windows are drawn 1:1, by other
    shaders, and are left alone. What is redrawn after a change was already two pixels
    wider than the change, which covers it.
  - **Checked, for the filter:** the place each pixel is read at, against the areas,
    at seven scales (a unit test). `scripts/vnc-smoke.sh` (two checks): the film
    server's 640×480 desktop, whose pattern has another colour in every pixel, in a
    window of 960×720 and of 1280×960: every pixel within 4 of 255 of the mean of the
    desktop's pixels under it (`tests/smoke/grid.py enlarged`). Live case B12, for
    what text looks like.
  - **Frame times** (this machine, a headless desktop, a 900×700 desktop with a film
    of 30 frames a second all over it, TigerVNC's JPEG at quality 2, 5 and 8, from
    `--debug=stats`): 50 to 54 updates a second from the server, each one on screen,
    none waiting; drawing and handing over a frame takes 1.5 ms on average and 2.2 ms
    at most (8 ms once, at the start). A session without a GPU shows as many. So the
    session isn't what limits the rate here, with planes or with pixels: the decoder's
    figures above are where the two differ. A comparison with other viewers is step
    8's.
  - **Checked, for the step:** 916 unit tests and clippy; all twenty smoke scripts
    (`scripts/smoke.sh --jobs 4`: 20 of 20 in 598 s), `vnc-smoke.sh` with 234 checks;
    the catalogue's 174 cases in 110 groups (B12 and V30 new, with a kind of server
    for V30: `wayvnc`).
- **Step 6, QEMU's audio** (merged 2026-12-23 as 1.2.10; the branch v6-audio, deleted):
  - **The exchange** (`crates/rfb/src/audio.rs`). The pseudo-encoding (-259) is in
    SetEncodings only where sound is wanted (`rfb::Options::audio`, a format: 48 kHz
    stereo from the session). A server that has sound answers with a rectangle of it:
    then the format goes out (samples of 16 bits, signed, which is what
    `crates/audio` plays) and the asking, once. QEMU says so again after every
    SetEncodings, and ours is sent again whenever the picture's quality follows the
    link: a second asking would be "audio already running" in QEMU's log. What comes
    is `Event::Audio` and `Handler::audio`: asked for, a stream's start, samples, its
    end. `Capabilities::sound` is set once the server has said it has sound.
  - **The samples' byte order isn't in the text.** QEMU's `ui/vnc.c` sends the low
    byte first whatever the pixels' order, so that is how they are read. Not seen
    from a QEMU: the other order would be heard as loud noise, which live case V31
    says to listen for.
  - **Limits of our own:** 1 MiB of samples a message, and a length that is whole
    samples for all the channels. A message of another kind or operation, or any of
    them from a server that never said it has sound, is a protocol error, as an
    unknown message type is.
  - **The session** (`crates/session/src/vnc.rs`) plays them through the output RDP's
    sound goes to (`session::sound::Output` over `crates/audio`: the jitter buffer,
    the drift correction, PipeWire or PulseAudio), with the statistics' same "Audio"
    line, `--audio-latency` and `--audio-delay`. The output opens at a stream's start,
    or at samples without one (QEMU says "begin" only when the guest starts to play:
    a client that joins mid-stream gets samples alone), and plays out at its end, at
    a reconnection (the new connection is asked anew) and at the session's end.
  - **"Remote audio" is VNC's row too** (`audiomode`, with "Audio buffer" and "Sound
    delay"): "Play on this computer", the default, asks for the sound; "Play on
    remote computer" and "Do not play" don't, and the server never hears that we take
    any. RFB has no word for "play it there": what a QEMU plays on its own machine is
    its audio backend's business.
  - **Not there:** the microphone (QEMU's display has none), the guest's volume (the
    text has none), and sound in step with the picture beyond what arriving together
    gives: RFB has no times on either.
  - **The strict test server** has sound as QEMU does (`Server::sound`: its word
    after each SetEncodings that names it; `Draw::Audio` and `Step::Sound` for a
    script, and `Step::At`, a clock for blocks that must keep time), and holds a
    client to the text: no audio message before the server's word, a format before
    the asking, formats and channels the text has, no second asking. A fuzzer's
    entry, `audio`.
  - **Checked:** the crate's tests (asked for only where wanted and once, the samples
    to the value, each thing a server may not send, each rule a client may not
    break); `scripts/sound-smoke.sh`, case V31, with `crates/rfb/examples/soundserver.rs`
    (the strict server playing 20 s of 20 ms blocks as QEMU's display does): the
    session asks, the player and the overlay's line are RDP's, no underrun and the
    stream's end is none, `--audio-latency` reaches the player, "Do not play" asks
    for nothing, and the strict server finds nothing wrong in what three sessions
    sent. With a sink of the run's own (CI) the tone is heard steady there; on this
    machine the sound server is the desktop's, so the server plays silence and
    nothing is recorded.
  - **Found on the way:** the server's example was first named `tone`, which an
    example of `crates/audio` is already: that one plays a tone aloud, a workspace's
    examples are built into one folder, and the suite's own build left the wrong one
    there (nine seconds of 440 Hz on the desktop's sound server, until the script
    stopped what it had started). Renamed; `scripts/smoke.sh --check` refuses two
    examples of one name.
  - **Checked, for the step:** 921 unit tests and clippy; the fuzzer's new target for
    a minute (a million inputs, no finding); all twenty smoke scripts
    (`sound-smoke.sh` with 80 checks, 18 of them V31's); the catalogue's 175 cases in
    111 groups (V31 new).
  - **Not checked:** QEMU itself. None is on this machine; live case V31 (group
    `vnc-qemu-sound`) is written and not run.
- **Step 7, QEMU's heads as one session** (merged 2026-12-23 as 1.2.11; the branch v6-heads, deleted):
  - **The probe.** QEMU 8.2.2 (Ubuntu 24.04's packages, unpacked under `~/.cache` with
    no root), a machine with two heads (`virtio-vga,max_outputs=2`) and a VNC display
    for each (`-vnc …,display=video0,head=N`), and a guest that is one program
    (`tests/qemu/init.c`, the init of an initramfs under Ubuntu's kernel) writing every
    input device's events on the serial line; QEMU's own trace (`input_event_*`) says
    which head's console each event was for. `scripts/qemu-heads.sh` is the probe made
    repeatable (`--fetch` gets QEMU and the kernel). It found, as QEMU's source reads
    (`ui/vnc.c`, `ui/input.c`):
    - each display hands its pointer, buttons and keys to the console of its own head,
      and to no other (`con 0`, `con 1`);
    - the pointer's place is a part of **that head's own picture**, scaled to 0 to
      0x7fff: the middle of a 720×400 head and the middle of a 640×480 one are the same
      0x3fff. Nothing places a head in a larger desktop;
    - an input device bound to a head (`-device usb-tablet,display=video0,head=1`) gets
      that head's events and no other's; a device bound to none gets every head's. So
      with the one tablet a machine usually has, the guest reads the same device for
      both heads and can't tell them apart; with no tablet, the PS/2 mouse's absolute
      extension takes both the same way;
    - keys reach the machine's one keyboard from either head.
  - **What follows from it.** Where a head's pointer lands is the guest's doing, not
    QEMU's. A system spreads a tablet that is bound to no screen over all its screens,
    so a viewer that sends each head's own coordinates (every viewer with a window per
    head) is right only while the guest has one screen. One session can be right in
    two ways, and has both:
    - **one tablet for all** (the default, the machine as it usually is): everything
      goes through the first head's connection, the pointer as the same part of that
      head's picture as it is of the whole desktop. The cost is in the protocol's
      whole pixels: with two heads of one width the pointer moves in steps of two;
    - **a tablet for each head** (`vnc heads tablets`, for a machine set up with
      `display=`/`head=` on each tablet and a guest that keeps each to its screen): the
      pointer goes through the head it is over, in that head's pixels, exact. A button
      let go over another head than it was pressed on is released where it was pressed.
  - **One session** (`crates/session/src/vnc/heads.rs`): a connection for each port,
    signed in one after the other so one question is asked at a time; the session is
    connected once all are. The desktop is the heads side by side in the order of
    their ports, tops level, on one surface: each connection's drawing steps are moved
    to its head's place, black under a lower head. A head that changes its size (a
    guest's mode change) makes the desktop anew, and the others are asked for all of
    their picture again (`SessionHandle::redraw`, new in the crate). Frames are
    acknowledged to the connection they came from. The pointer's shape is that of the
    head the pointer is over. Keys go with the pointer in the second way, a release to
    the head that has the press. The clipboard and the sound are the first head's
    connection's. A connection that breaks is made again by itself, as any; the session
    says "reconnecting" until every one is back, and ends when one ends.
  - **The desktop's screens are the heads** (`Event::Screens`), so with "Use all my
    monitors" each head is full screen on a monitor of ours, by the code a fixed VNC
    desktop with several screens already uses; the desktop takes no size from us.
  - **The sign-in:** a further head tries what signed the first one in before anyone
    is asked: read from the keyring, where the first connection's password is held
    for the session (or saved), never from the session's memory; what its server
    takes is held for that connection too, so each comes back by itself. A head with
    another password asks for it, naming its port.
  - **Settings:** `vnc heads:s:5901, 5902` (the ports of the other heads on the same
    computer, left to right after the address's own; "Ports of the computer's other
    screens" on the dialog's Display page, advanced) and `vnc heads tablets:i:1` ("A
    pointer device for each screen"). Ports only, and only from a file of one's own:
    a file from elsewhere doesn't say where else the first screen's password is
    offered. `--check` says what the session would join, or why not.
  - **Not there:** heads above one another, or in another order than their ports';
    a head's size asked for from here; a head added or taken away while the session
    runs (a head the guest switches off shows QEMU's own "not active" picture).
  - **Checked:** the arithmetic by unit tests (the layout, the steps moved, frames
    acknowledged, input sent where it belongs, both ways); two strict test servers of
    different sizes joined end to end, the picture theirs side by side to the pixel on
    the strict canvas and each server's record of the input; the sign-in shared through
    the keyring's stand-in; `scripts/vnc-smoke.sh` with two Xvnc servers as a machine's
    screens (one desktop, the second signed in with nobody asked, clicks and keys at
    the right server in both ways, each screen on one of two monitors);
    `scripts/qemu-heads.sh` against QEMU 8.2.2, 24 checks: the probe's findings, and
    the session in both ways down to the device the guest reads.
  - **Checked, for the step:** 932 unit tests and clippy, the heads' tests twelve
    times under full load; all twenty smoke scripts (`vnc-smoke.sh` with 257 checks);
    the catalogue's 176 cases in 112 groups (V32 new); the branch's CI.
  - **Not checked:** a guest with a desktop. That X, a Wayland compositor or Windows
    spreads one tablet over two screens as expected, and keeps two tablets to their
    screens when told to, is for live case V32 (group `vnc-qemu-heads`), not run.
- **Step 8, the comparison** (merged 2026-12-23 as 1.2.12; the branch v6-compare, deleted):
  - **`scripts/compare-vnc.sh`** runs one Xvnc desktop (1280×720, this machine)
    through rustytsc, TigerVNC's vncviewer, remote-viewer (gtk-vnc) and Remmina
    (libvncclient), each with the settings it starts with, each on a headless sway,
    with nobody at the keyboard: a film over the whole desktop, scrolling text, a
    quiet desktop, and the film through a link of 10 Mbit/s (the crate's `slow`
    relay). Unlike the compare scripts before it, nobody has to do the same thing
    twice by hand.
  - **Measured off the screen, the same for every viewer** (`tests/compare/watch.c`,
    wlr-screencopy with damage): the films carry their frame number in a corner as a
    Gray code of eight cells, read from each of the output's frames, which gives the
    frames that reached the screen, those that never did, and the longest
    standstill; a window on the remote desktop changes colour at every key
    (`tests/compare/answer.c`), and the time from the press here to the first frame
    with the new colour is the way there and back. The viewers' processor time is
    /proc's, the compositor's beside it; what the server sent is Xvnc's own count
    for the connection.
  - **The measuring checked against itself:** a row with no viewer (the film on the
    screen itself) reads 30.0 frames a second with none missed, and a key's answer
    in 1 ms. Two full runs agree within a point on every figure.
  - **Found while building it, all in the measuring and none in a viewer:** the
    remote pointer's shape sat on the pixel read for the answer's colour (now read
    near the answer's corner; keys not pressed for that reason are counted apart, as
    "unseen"); a plain binary frame number read as numbers never sent where a viewer
    draws an update in pieces (hence the Gray code); TigerVNC's viewer takes keys
    only with the X focus, which nobody gives on an X server with no window manager
    (`tests/compare/xfocus.c`).
  - **The other viewers without root** (`--fetch`): Ubuntu's packages unpacked under
    `~/.cache/rustytsc/viewers`. TigerVNC's viewer, an X program, runs on an Xwayland
    started as a window of the sway (sway's own needs `/tmp/.X11-unix` to be root's
    with the sticky bit, which WSL's isn't); Remmina looks for its plugins in
    `/usr/lib` alone, so its unpacked copy is given the folder's path.
  - **The figures** (2026-12-23, 20 s a run, a share of one core; rustytsc 1.2.11,
    TigerVNC 1.13.1, virt-viewer 11.0 with gtk-vnc 1.3.1, Remmina 1.4.43 with
    libvncclient 0.9.14):

    | | rustytsc | rustytsc, JPEG 8 | TigerVNC | remote-viewer | Remmina |
    |---|---|---|---|---|---|
    | Film: processor | 20.4 % | 18.1 % | 30.2 % | 60.8 % | 24.4 % |
    | Film: for each frame | 6.9 ms | 6.0 ms | 10.1 ms | 20.5 ms | 8.1 ms |
    | Film: frames a second (never shown, of 600) | 29.8 (5) | 30.0 (0) | 30.1 (0) | 29.7 (7) | 30.1 (0) |
    | Film: sent by the server | 210 Mbit/s | 63 Mbit/s | 67 Mbit/s | 209 Mbit/s | 373 Mbit/s |
    | Film: compositor | 1.7 % | 2.4 % | 2.3 % | 7.4 % | 6.9 % |
    | Text: processor | 9.8 % | 17.4 % | 27.4 % | 36.6 % | 21.4 % |
    | 10 Mbit/s: frames a second | 19.9 | 5.2 | 7.5 | 1.6 | 0.9 |
    | 10 Mbit/s: a key to its picture (half within) | 121 ms | 385 ms | 277 ms | 912 ms | 1252 ms |
    | Quiet: processor | 0.3 % | 0.3 % | 0.2 % | 0.3 % | 0.3 % |
    | Quiet: a key to its picture | 11 ms | 11 ms | 9 ms | 12 ms | 12 ms |

  - **What they say of "VNC: what we add":**
    - *Tight's JPEG converted on the GPU:* with the pictures TigerVNC's viewer asks
      for, 18 % of a core against its 30 % (6.0 ms a frame against 10.1).
    - *Every rectangle a GPU operation, uploaded only where it changed:* text at 10 %
      against 21 to 37 %; the compositor at 1.5 to 2.4 % beside us and about 7 %
      beside the GTK viewers, which hand over whole pictures.
    - *Pacing, and the quality following the link:* through 10 Mbit/s 20 frames a
      second and a key answered in 121 ms; the next best shows 7.5 and takes 277 ms,
      the other two about one frame a second and a second for a key.
  - **Where we are no better, and said so in the wiki:** a quiet desktop (every
    viewer within 9 to 12 ms and 0.2 to 0.3 % of a core); with exact pictures on
    the fast link 5 to 9 of 600 frames never showed (as for remote-viewer, which
    gets the same 210 Mbit/s; none with JPEG); and with a JPEG quality fixed in the
    file the slow link decides, the two viewers showing the same (next point).
  - **The slow link's row with JPEG 8 was not like for like** (looked into
    2026-12-23, after the merge, and merged as 1.2.13; it read as 5.2 frames a second for us against 7.5
    for TigerVNC's viewer). TigerVNC's viewer doesn't hold the quality it starts
    with: its log says "Throughput 15103 kbit/s - changing to quality 6" (its
    AutoSelect goes from 8 to 6 under 16 Mbit/s), and the server's count shows it,
    JPEG at 1:20 where the fast link's was 1:12. Measured with the quality the same
    on both sides, 20 s each through 10 Mbit/s:

    | Quality | rustytsc | TigerVNC's viewer |
    |---|---|---|
    | 8 (TigerVNC with `-AutoSelect=0`) | 5.2 frames a second, a key in 385 ms | 5.0, 354 ms |
    | 6 (TigerVNC left alone) | 8.0, 257 ms | 7.5, 277 ms |

    So nothing is slower in our session; a fixed quality is a fixed number of bytes
    a frame, and the link divides. "Automatic" is our answer to what AutoSelect
    does, and goes further (19.9 frames a second). The two runs are repeatable:
    `COMPARE_QUALITY=6` for the rustytsc-jpeg row, `COMPARE_TIGERVNC_ARGS=-AutoSelect=0`
    for TigerVNC's viewer.
  - **Not measured:** H.264 (Xvnc doesn't send it), the sharp filter, the cursor,
    sound, reconnecting: nothing here compares them. And nothing on a desktop that
    composes on the GPU: the sway here draws on the processor (pixman) in WSL2, so
    the figures compare the viewers with one another on this machine and are no
    absolute numbers. `scripts/compare-vnc.sh` is not one of CI's: it takes 14
    minutes and needs the other viewers.
  - **Checked, for the step:** the measuring against itself (the row with no viewer,
    two full runs alike); 932 unit tests and clippy (no Rust changed); the branch's
    CI, and CodeQL with no open alert.

### After V6: a still picture made exact (2026-12-23; merged 2026-12-24 as 1.3.0)

Asked for after the comparison: what could we do against JPEG's marks that the others
don't, and is it worth it. Three things were weighed, and each was measured before
anything was said of it.

- **The repair (built).** The connection keeps a map, in squares of 16 pixels, of
  what last came as Tight's JPEG (`crates/rfb/src/repair.rs`). A square is exact
  again once exact rectangles of one update cover all of it; CopyRect carries its
  source's state along; a new size clears the map. Once no update with JPEG has
  come for half a second, nothing waits on the socket, the levels are settled and
  the picture is shown, the session sends SetEncodings without a quality level and
  asks for one piece again, not incrementally: whole rows of squares from the first
  that holds JPEG, as much as the link carries in a fifth of a second (512×512
  pixels while its speed isn't known), so that a key never waits behind it. When
  the piece's squares are clean it asks for the next at once, or puts the levels
  back. An answer with JPEG in it, or none within three seconds, is a failed try:
  the wait doubles, to a minute at most. Anything that moves meanwhile comes as
  the server sends it; the ladder of "Automatic" doesn't judge those updates.
  "Make a still picture exact" (`vnc repair:i:0`, Experience, advanced) turns it
  off: default on, and without meaning where "Picture quality" is "Exact".
  H.264 isn't JPEG and isn't asked for again.
- **What the servers do by themselves** (found by the live trial, and not what the
  first text said): TigerVNC's Xvnc sends a quiet picture once more, but as JPEG
  of its best quality, not exact: 40 % of the pixels stay off, by 4 of 255 at
  most. x11vnc sends nothing again. So the repair runs against both.
- **The picture's error, measured** (`scripts/compare-vnc.sh --still`): a film that
  stops on its last frame (a fractal with a panel of text; 12 s), the server's
  picture read off its X display, each viewer's off the output 0.25, 1, 3 and 6 s
  after the last frame showed (`tests/compare/watch.c still`, `differ.c`), from
  Xvnc and from x11vnc on the same display, each also through 10 Mbit/s. Six
  seconds after the film stopped (pixels that aren't the server's / the mean
  distance of a colour / the greatest, of 255):

  | | Xvnc | Xvnc, 10 Mbit/s | x11vnc | x11vnc, 10 Mbit/s |
  |---|---|---|---|---|
  | rustytsc | exact | exact (by 3 s) | exact | exact (by 6 s) |
  | rustytsc, JPEG 8 | exact (by 1 s) | exact (by 3 s) | exact (by 3 s) | exact (by 6 s) |
  | the same, repair off | 39.5 % / 0.20 / 4 | 42.2 % / 0.21 / 4 | 68.0 % / 1.19 / 34 | 67.7 % / 1.17 / 40 |
  | TigerVNC's viewer | 41.3 % / 0.21 / 4 | 45.3 % / 0.23 / 4 | 70.4 % / 1.18 / 35 | 73.6 % / 2.22 / 61 |
  | remote-viewer | exact | exact | exact | exact |
  | Remmina | exact | exact | exact | exact |

  The repair took 0.83 to 0.94 MB for this picture (hard to pack: a fractal), one
  hundredth of the film's 98 MB on the fast link, a twentieth of its 17 MB on the
  slow one. The two GTK viewers are exact because they take no JPEG at all, which
  is also why they show one or two frames a second through 10 Mbit/s: the repair
  is the still picture of the one kind with the moving picture of the other.
  With "Automatic" on a fast link no JPEG comes and nothing is asked for again.
- **Is it worth it:** yes against a server like x11vnc (errors of 35 to 61 of 255
  on seven pixels of ten, for as long as the picture stands, gone within seconds);
  against TigerVNC's server it buys the last 4 of 255, which nobody sees, for
  0.9 MB a picture. That is the price of knowing the picture is the server's, and
  the switch is there for a metered link.
- **Making colour again with the brightness as a guide (measured here on the
  processor; built since, see the next section):**
  JPEG at its lower qualities and H.264 4:2:0 carry colour at half the size each
  way; we make it full size with a linear filter, as everyone does.
  `scripts/compare-chroma.sh` (`tests/compare/chroma.c`) does that and a filter
  that weighs each colour sample by how near its brightness is to the pixel's, on
  the processor, on a picture's planes alone and through JPEG and x264:

  | Planes through | Text in colour: linear | guided | Fractal: linear | guided | Smooth colours: linear | guided |
  |---|---|---|---|---|---|---|
  | nothing | 21.5 dB, 15.2 % far off | 24.4 dB, 7.3 % | 23.5 dB | 23.9 dB | 53.9 dB | 53.9 dB |
  | H.264, crf 22 | 21.3 dB, 16.4 % | 23.6 dB, 9.5 % | 23.3 dB | 23.5 dB | 48.6 dB | 48.6 dB |
  | H.264, crf 30 | 20.5 dB, 20.2 % | 21.9 dB, 16.8 % | 22.5 dB | 22.6 dB | 44.8 dB | 44.8 dB |
  | JPEG, low quality | 19.3 dB, 26.5 % | 19.9 dB, 24.8 % | 21.4 dB | 21.4 dB | 39.9 dB | 39.9 dB |

  ("Far off": a pixel with a colour more than 24 of 255 from the picture's.) So
  2 to 3 dB and half the far-off pixels on coloured text at good qualities, a
  little on busy pictures, nothing lost on smooth ones, and less the harder the
  codec squeezed. Black on white gains nothing: brightness carries it. Where it
  would count: H.264 4:2:0, which is RDP's AVC420 (a server without AVC444) and
  wayvnc; coloured text there stays smeared for as long as it stands, since
  nothing repairs it. For VNC's JPEG it counts for little: TigerVNC halves the
  colour only at its lower qualities, and a still picture is now repaired. A
  shader for the H.264 path is worth trying, behind a setting and measured on a
  real AVC420 session first; the figures here are a synthetic picture's, and PSNR
  is not the eye. (The "linear" columns are what VNC's H.264 got; RDP's AVC420
  got less, as the next section found.)
- **Not worth it, by what the codecs do** (not measured): removing banding or
  noise (the picture is a desktop's, exact where it stands still), a deblocking
  filter for JPEG (only the low qualities block, and those are now repaired once
  still), learned upscaling.
- **Found in the measuring, and put right:** TigerVNC's viewer, on an X screen
  of the desktop's own size, makes its window smaller and shows a part with scroll
  bars; its first figures here were the cut picture's. Its X screen is now larger,
  and the film that stops carries a second mark in its far corner: a viewer that
  doesn't show it isn't judged. The runs of `--still` measure no time, so
  `--jobs 3` runs the viewers side by side (3.5 minutes where one after the other
  took 12), each job with a server, a desktop and ports of its own; the figures of
  the two ways agree.
  The viewer's rows of step 8 were measured with that cut window; measured again
  with the whole one they hold: the film at 29.7 % of a core and 9.9 ms a frame
  (30.2 % and 10.1 then), text at 28.5 % (27.4 %), 7.5 frames a second through
  10 Mbit/s (7.5), a key in 308 ms (277).
- **Checked:** the map and the pieces by unit tests; the exchange against the
  strict test server, with and without fences (what is asked for, the levels sent
  and put back, the picture then the server's); `scripts/rfb-servers.sh` against
  Xvnc and x11vnc (the picture to the bit); the comparison above. 939 unit tests
  and clippy; the repair's tests 12 times under full load; all twenty smoke
  scripts (`scripts/vnc-smoke.sh` with 257 checks, `scripts/rfb-servers.sh` with
  152: the repair is on in every session they start); the catalogue's 177 cases
  in 113 groups (V33 new); the branch's CI, and CodeQL with no open alert.
- **Not checked:** a server that answers the exact request with JPEG all the same
  (none here does: the wait and its doubling are unit-tested, the path through the
  session is not); live case V33 (group `vnc-still-exact`), not run.

### After V6: H.264's halved colour, made full size with the brightness as a guide (2026-12-24; merged as 1.4.0)

Asked for after the measurement above: try it on the GPU for H.264 4:2:0, and measure
whether it is worth keeping. The branch starts from `vnc-repair`.

- **What was there, and it was two things.** VNC's Open H.264 comes as the picture's
  own planes (`GfxOp::UploadPlanes`), and the shader read each colour between its
  samples (the linear filter), from where H.264 puts a sample: level with the left
  pixel of a pair, between two rows. RDP's AVC420 comes through FreeRDP, which gives
  every colour sample to its four pixels with no filter at all
  (`general_LumaToYUV444`); the shader (`GfxOp::UploadYuv`) only made red, green and
  blue of that. So RDP's AVC420 was shown the "nearest" way, not the linear one the
  measurement above took for granted. An RDP server makes a colour sample from the
  mean of its four pixels (MS-RDPEGFX says so for AVC444's main view; FreeRDP's
  server and our test server do it), so its place is the middle of the four: a kind
  of planes of its own, `Colours::Screen`.
- **What was built.** "Sharper colour in H.264 video" (`rustytsc guided colour:i:1`;
  the Codecs page, under "Drawing", with the advanced settings; off by default; for
  every protocol).
  - The planes' shader (`PLANES_FRAGMENT`, `crates/session/src/render/compositor.rs`)
    has a second path. A pixel takes the four colour samples around it, each weighed
    by its distance, as the linear filter does, times 1 / (1 + (d / 10)²), d being
    how far the brightness at the sample's place is from the pixel's own, of 255
    (`remote::GUIDE`; "guided 10" above). The brightness at a sample's place is read
    by the sampler's filter: the mean of the two pixels above each other for VNC, of
    the four for RDP. Thirteen texture reads a pixel where the plain path has three.
  - RDP's AVC420 pictures, which arrive with their colours doubled, are halved again
    on the processor (`remote::halved`) and go through the same shader.
  - Without a GPU (`--renderer=shm`) the processor does the same sums for VNC
    (`Planes::to_bgra_guided`; the connection makes the pixels there, so
    `rfb::Options.guided`). RDP without a GPU is FreeRDP's own drawing, left alone.
  - Left as they were: pictures with all their colour (AVC444, and its two halves),
    JPEG (little to gain, measured above, and a still picture is repaired), and an
    RDP rectangle that begins on an odd pixel (its first column is half a square).
  - A rectangle is filtered by itself: at its edge a pixel has only the samples
    inside it, as before.
- **Measured in real sessions:** `scripts/compare-guided.sh` starts a
  headless desktop and shows it the picture of `scripts/compare-chroma.sh` (a
  fractal, smooth colours, coloured text on coloured grounds; 1280×720) as Open
  H.264 from the strict VNC test server (`rfb`'s `film` example, x264) and as AVC420
  from our RDP test server (`gfx picture FILE`, `gfx qp N`, new), the setting off and
  on, software decoding, then compares a picture of the session's window with the
  picture that was sent:

  | The stream | The setting | Coloured text: PSNR | far off | Fractal: PSNR | Smooth colours: PSNR |
  |---|---|---|---|---|---|
  | VNC, 41 kB a frame (crf 14) | off (linear) | 21.5 dB | 15.2 % | 23.5 dB | 51.6 dB |
  |  | on | 23.6 dB | 9.6 % | 23.8 dB | 51.6 dB |
  | VNC, 27 kB (crf 22) | off (linear) | 21.5 dB | 15.4 % | 23.5 dB | 50.3 dB |
  |  | on | 23.5 dB | 9.8 % | 23.7 dB | 50.3 dB |
  | VNC, 16 kB (crf 30) | off (linear) | 21.3 dB | 16.3 % | 23.3 dB | 48.7 dB |
  |  | on | 23.0 dB | 11.5 % | 23.4 dB | 48.7 dB |
  | VNC, crf 22, the samples made from the middle | off (linear) | 21.2 dB | 15.5 % | 23.2 dB | 50.3 dB |
  |  | on | 23.0 dB | 10.2 % | 23.4 dB | 50.3 dB |
  | RDP's AVC420, quantizer 0 (nothing lost) | off (each sample for four pixels) | 21.9 dB | 11.9 % | 23.4 dB | 41.5 dB |
  |  | on | 24.1 dB | 7.0 % | 23.6 dB | 43.8 dB |
  | RDP's AVC420, quantizer 16 (the test server's usual one) | off | 21.9 dB | 12.0 % | 23.4 dB | 41.5 dB |
  |  | on | 24.1 dB | 7.1 % | 23.6 dB | 43.6 dB |
  | RDP's AVC420, quantizer 26 | off | 21.9 dB | 12.2 % | 23.3 dB | 40.4 dB |
  |  | on | 23.9 dB | 7.4 % | 23.4 dB | 42.1 dB |
  | RDP's AVC420, quantizer 34 | off | 21.5 dB | 13.7 % | 22.9 dB | 37.7 dB |
  |  | on | 23.3 dB | 9.4 % | 23.0 dB | 39.1 dB |

  ("Far off": a pixel with a colour more than 24 of 255 from the picture's.) On
  coloured text 1.7 to 2.2 dB and three to four tenths fewer far-off pixels, for
  both streams and at every quality tried; 0.1 to 0.3 dB on the fractal; smooth
  colours the same for VNC and 1.4 to 2.2 dB better for RDP, where "off" is blocks
  of four. A stream whose samples were made from the middle and read as if from the
  left (what a VNC server's encoder may do, and says nowhere) loses 0.3 to 0.6 dB
  either way and keeps the gain. Without a GPU the figures are the GPU's to 0.03 dB.
- **The shader against the processor.** The script has `tests/compare/chroma.c`
  make the guided picture from the decoded planes and holds the session's picture
  against it: at most 1 of 255 apart everywhere, for each VNC film on the GPU and
  without it, and for RDP with nothing lost. The plain pictures are checked the same
  way, which shows the measuring itself adds nothing. Unit tests hold
  `to_bgra_guided` to a second writing of chroma.c's sums in f64, for both places
  of the samples.
- **What it costs.** With `--debug=frames` a session now says how long the GPU took
  for a picture's colours (the draw alone, between two `glFinish`). On this
  machine's GPU (an RTX 4070 Ti, through D3D12 in WSL) a 3840×2160 picture took
  0.52 ms off and 0.55 ms on (16 pictures each); at 1280×720, 0.35 to 0.54 ms off
  and 0.37 to 0.45 ms on (4 or 5 pictures each): no difference to tell from the
  noise. On the processor, where there is no GPU, it is not free
  (`cargo test --release -p remote guided_speed -- --ignored --nocapture`): a
  1280×720 picture's colours take 7.3 ms plain and 13.6 ms guided on one core, so
  video at 30 pictures a second pays a fifth of a core more. Halving RDP's doubled
  colours again takes 0.1 ms.
- **Is it worth keeping:** yes, and off by default for now. The gain on coloured
  text is the one the processor's measurement promised, it holds through a real
  decoder and the real shader, nothing measured gets worse, and on a GPU it costs
  nothing that shows. It stays off until someone has looked at it on Windows'
  own AVC420 and on a moving picture (live case D11): every figure here is one made
  picture's, standing still, and PSNR is not the eye. If that look finds nothing,
  on by default where a GPU draws is the next step; without a GPU it should stay a
  choice, for its cost.
- **Found on the way, and put right:** the smooth third of the measured picture
  was not the same from run to run (ffmpeg's `gradients` draws other colours each
  time, whatever its seed); its colours and its line are now named
  (`tests/compare/picture.sh`, shared by both scripts), two runs give the same
  picture and the same table, and the smooth column of the table above is measured
  again (the other columns did not move).
- **Checked:** the sums by unit tests (5 new in `remote`, one in the session's
  desktop); the catalogue's tip; `scripts/compare-guided.sh`, 11 checks of one
  picture against another, all passing; 945 unit
  tests (two more that only time something) and clippy; `scripts/gfx-smoke.sh`
  (46 checks, the system build's one skipped) and `scripts/vnc-smoke.sh` (257),
  with the setting off as everywhere: the plain path's brightness is still read
  pixel by pixel, though its texture now has the sampler's filter for the guided
  path, and the test server changed; `scripts/smoke.sh --check`.
- **Not checked:** Windows' own AVC420 (where its encoder takes a colour sample
  from, and how the result looks: live case D11, group `guided-colour`, not run);
  wayvnc or any VNC server but our test server; a moving picture (a brightness
  that flickers with the codec's noise could make the colour flicker with it: not
  measured); hardware decoding (the decoded planes take the same path, but every
  run here decoded in software); a GPU that isn't this one, an integrated one above
  all; a picture that arrives in pieces (the seams between rectangles are as
  before, not better).
- **Checked again for the merge**, on the branch with main's 1.3.0 in it (the
  work was built on the repair's branch before that merged): 945 unit tests and
  clippy; `scripts/compare-guided.sh` once more; all twenty smoke scripts; the
  catalogue's 178 cases in 114 groups (D11 new); the branch's CI, and CodeQL with
  no open alert.

### V7. Later, each on its own

- Connecting through SSH: done 2026-12-30 with SPICE's (see S3's progress there).
- Proxmox's consoles, VNC inside a WebSocket: done 2027-01-01, 1.15.0.
  - **For:** machines with the standard display, which Proxmox opens in noVNC and has no
    SPICE for; containers and serial consoles too, which it gives as VNC as well.
  - **How:** the crate `proxmox` signs in to the API (a password, a second factor's code, or
    an API token), finds the machine anywhere in the cluster, asks for its console
    (`vncproxy`) and opens the WebSocket. A thread carries that to a socket of this
    computer's, which the RFB crate takes as it takes an SSH tunnel's: nothing of RFB changed.
  - **Setting:** `vnc proxmox machine` (a number or a name); the address is then the Proxmox
    server's, port 8006 unless it says another.
  - **An end Proxmox doesn't explain:** a machine shut down and its web service started anew
    close the connection alike, without a WebSocket's Close (seen with 9.3.1). So the console
    is asked for again, and "isn't running" ends the session.
  - **Left out:** a second factor by security key, which a browser alone can do (an API
    token signs in without it); a list of machines to pick from; starting one that is off.

### What VNC won't have

RemoteApp, drives, printers, USB, smart cards, cameras, the microphone, the RD Gateway and
mstsc's `.rdp` features: RFB has none of them. The Capabilities value and the catalog's
`protocols` keep those menus and settings out of VNC sessions, rather than showing them
greyed everywhere.

## SPICE, after VNC

For virtual machines: QEMU/KVM under libvirt (virt-manager, GNOME Boxes), Proxmox VE and
oVirt. It starts once VNC's V5 is done, on the modules and the interface VNC proved.

**A library this time: spice-client-glib** (spice-gtk's GTK-free half, LGPL-2.1, linked
dynamically, its notices in `scripts/notices.sh`). SPICE is several times RFB's size:
separate channels for display, inputs, cursor, sound in and out, the guest agent, USB,
smart cards and folder sharing; QXL drawing commands; QUIC, LZ, GLZ and LZ4 images; video
streams through GStreamer. Writing our own isn't worth it, and spice-client-glib is what
virt-viewer and Boxes use, so servers are tested against it. It runs its GLib main loop
on a thread of its own, as FreeRDP runs on its own.

### S1. The SPICE module (weight 4)

- `crates/spice-sys` (bindings, as `freerdp-sys`) and `crates/spice`, the safe wrapper
  implementing `Backend`, in the shape `freerdp` has.
- The library is loaded at run time (`libloading`, as libsecret is): a build with SPICE
  still starts where spice-client-glib isn't installed, and SPICE says what is missing.
- **Packages:** the .deb and .rpm recommend it (Ubuntu's `libspice-client-glib-2.0-8`,
  Fedora's `spice-glib`); the Flatpak builds spice-protocol, spice-gtk (GTK off), usbredir
  and its codecs as modules, as it builds FreeRDP. GStreamer comes with the GNOME runtime.

**Progress (2026-12-30, branch `spice`, merged that day as 1.11.0):** the module is built, and the packages bring the
library.
- **`crates/spice-sys`** declares the two dozen functions used, by hand, and nothing is needed
  to build: the rest of the library is GObject's properties and signals, which the `glib`
  crate reaches by name. **`crates/spice`** runs it: `Session::connect`, a `Handler`, and
  a `SessionHandle` that is the `Backend`.
- **One connection in a process:** the library keeps its timers on GLib's default main
  context, so the connection's thread runs that one. A second says so and ends.
- **GStreamer reads its plugins before the library connects** (`ready_media`): under a second
  the first time, but many on a slow disk. The library would do it with the first display,
  while the 10 s for a picture run and the server waits; the session then ended with "shows
  no picture", and QEMU crashed once as it was left (libspice-server 0.16.0).
- **Nothing of this machine's is offered:** the library's own defaults share `~/Public`,
  sound and USB devices; all are off until a setting asks for them.
- **The .deb and .rpm recommend** the library, GStreamer's plugins for the video a machine
  sends (base, good, libav) and ssh, and suggest the plugins ("bad")
  with the parser that H.264 needs; without it such a video comes as pictures. apt and dnf install what is recommended; without it RDP and VNC are
  whole, and SPICE says what is missing. On a bare Ubuntu 24.04 that is 231 MB to download
  instead of 75. Arch's recipe names spice-gtk, gst-libav
  and openssh as optional.
- **The Flatpak builds it:** spice-protocol, usbredir, phodav and spice-gtk without GTK, each
  licence with it. GStreamer, its decoders and ssh are the runtime's. No helper for USB
  (polkit doesn't reach into the sandbox): only devices the user may open anyway.
- **The AppImage uses the system's**, as it does FFmpeg: GStreamer's plugins are the
  system's and must be of the library's own version. The system's libraries then sit beside
  the session's, whose names are their own (`scripts/appimage.sh`).
- **`rustytsc-session --capabilities`** has a line for it (`spice: yes (spice-client-glib
  0.43)`), which the package tests read.
- **Checked (2026-12-30), in clean containers:** the .deb on Ubuntu 24.04 and Debian 13, the
  .rpm on Fedora 45, Arch's recipe, and the AppImage on all four (`appimage-test.sh`,
  `aur-test.sh`). The smoke cases ran with the Flatpak's and the AppImage's own session; in
  the Flatpak not those that need a password store, which the test desktop hasn't.

### S2. SPICE sessions (weight 3)

- **Picture:** the display channel's primary surface is copied, rectangle by rectangle as
  the library invalidates them, into the session's GPU surface, as RDP's classic drawing
  is today; video streams arrive already decoded into it.
- **Keys:** SPICE takes PC scancodes, the ones `InputEvent::Key` already has: no keysym
  mapping, no layout mismatch.
- **Size and monitors:** through the guest agent (spice-vdagent): the window's size and
  each monitor become the guest's, as dynamic resolution and several monitors do for RDP,
  one full-screen surface per monitor; without the agent, each guest display on a picked
  local monitor, scaled as smart sizing does (see "Several monitors, per protocol").
- **Sound** out and in through `crates/audio` (the jitter buffer, PipeWire): the same
  "Remote audio" settings as RDP, the same rows.
- **Clipboard** through the agent: text, images; mapped onto `clipformat.rs`'s formats.
- **Security:** TLS with the CA from the file or the system, and the host subject the
  `.vv` file names, through the certificate prompt; the ticket password through the
  password prompt; Proxmox's proxy (`spiceproxy`, an HTTP CONNECT).

**Progress (2026-12-29, the same branch), the first part:** `spice://host:port` opens a
session with a virtual machine's screen, keyboard, mouse and password.
- **Picture:** changed rectangles are gathered, joined where they meet, and copied out a
  frame at a time; with three frames not yet shown nothing is copied, and what changes
  meanwhile is one later frame. Sizes change with the machine's screen. With and without
  the GPU.
- **Input:** keys by scancode, Pause, the locks, the wheel, five buttons; the mouse as a
  place or as motion, whichever the machine takes, with the pointer locked by Ctrl+Alt+M.
- **Password:** three tries, saved and held in the keyring as VNC's are (below).
- **Left of S2:** nothing. (The rows every protocol has all do something for SPICE since
  several monitors were built, below.)
- **Checks:** unit tests, and `scripts/spice-smoke.sh` against a real QEMU with the
  one-sector guest (30 s). A guest with a system in it: below, with the agent. **Not tried:**
  another computer.

**Progress (2026-12-29, the same branch), TLS and saved passwords:**
- **The port says whether it has TLS:** `spice://host:port` takes either kind. The server is
  reached once before the library connects (`crates/spice/src/reach.rs`): a port that
  answers in TLS is used with TLS alone, for every channel; one that answers otherwise is
  used as it is, and said not to be encrypted. A failed TLS handshake is an error, never a
  reason to go on without. `spice security` ("Encryption", as VNC's) can require TLS.
- **The certificate** is checked against the system's authorities and the host's name. One
  that doesn't verify is the user's to judge, as VNC's is: remembered with "always", a
  warning when it has changed, `--cert-fingerprint`. The library is then held to that
  certificate's public key, or to one that verifies for the host by itself (its `verify`
  as `pubkey+hostname`), so a server put in its place later gets nothing.
- **Shared with VNC, not written twice:** the sign-in's rules are `session/src/signin.rs`
  now, with their tests, for both; the handshake that leaves a certificate to the user is
  `crates/tls`, for `rfb` and `spice`.
- **A server that wants a channel without TLS** (QEMU's `plaintext-channel`) isn't given it:
  without the display or the inputs the session ends, without the cursor it goes on.
- **Doesn't work:** a certificate the user accepts, signed by an intermediate authority that
  is sent without its unknown root: the library refuses the chain whatever the key. The
  error says so; the root among the system's authorities helps.
- **Not looked at:** a machine that migrates to another host during a session, which the
  server tells the library to follow.
- **Checks:** unit tests against the real library with servers that change their certificate
  between the two connections; `spice-smoke.sh`'s `tls` and `trust`, the second through a
  relay that sees each connection begin with TLS.

**Progress (2026-12-29, the same branch), the agent: the window's size and the clipboard:**
- **It may come and go:** the agent runs in the guest's system, so the session starts
  without it and learns what it can do when it speaks (`Handler::capabilities`, which the
  session's own `Event::Capabilities` carries on, as for VNC). Without it the picture is
  scaled to the window.
- **Size:** the first display takes the window's size, as "Resize the remote desktop" says.
- **Clipboard:** text and pictures (PNG; from the machine a BMP too), both ways, 64 MiB at the
  most; only what was copied, never what is merely selected. Text goes with the line ends the
  agent asks for. The "Clipboard" setting turns it off, and a file from elsewhere has to be
  allowed it, as for VNC. HTML, RTF and files don't go: the agent has no such types, but for
  files in a folder it shares (S4).
- **Checks:** unit tests of the conversions, and `spice-smoke.sh`'s `agent`: the real
  spice-vdagent 0.23, run on this side with an X server of its own, behind a guest of one
  sector that passes its bytes on (`tests/smoke/ses-agent.S`; some 36 KB a second).
- **With a real system in the machine** (2026-12-29: Ubuntu 26.04's kernel and programs in
  QEMU here, GNOME Shell 50 on Wayland, the packaged agent): the picture, moving ones too,
  the pointer's shapes, clicks and typing; text and a picture both ways, 20 MB to the machine
  in some 3 s and 10 MB from it in under 1 s; the agent stopped and started again during the
  session. Nothing had to be changed.
- **Whether the desktop follows the window is the guest's to do:**

  | The machine's graphics | GNOME 50 on Wayland | Plasma 6.6 on Wayland | X with no desktop on it |
  | --- | --- | --- | --- |
  | virtio | follows | follows | only when told (`xrandr --auto`) |
  | QXL | stays; remote-viewer gets no more | follows | only when told |
  | plain VGA | stays, though its agent is asked | stays | follows |

  With virtio and QXL the server gives the size to the graphics card, not to the agent. A
  desktop that stays is scaled to the window.
- **Plasma's clipboard manager waits for a copy only so long:** with a debug build, which
  takes half a second to convert 10 MB, text over some 4 to 10 MB copied here came out empty there
  (the guest's agent then hangs on to a transfer nobody reads). A release build is as quick
  as remote-viewer is: 60 MB arrives. So the conversion's speed matters: measure it in a
  release build when it is changed.
- **libvirt** (12.0, its system service, 2026-12-29): a machine with virt-install's own
  defaults (virtio graphics, the port chosen by libvirt, sound, USB redirection), at the
  address `virsh domdisplay` gives: all of the above works, but for one thing seen in the guest:
  its agent at times said "out of memory allocating clipboard buffer" for 10 MB copied there,
  and the paste here gets nothing.
- **A machine with 3D acceleration** (`gl=on`) shows no picture through a port, in rustytsc
  ("shows no picture") or in remote-viewer (QEMU 10.2): it takes the local socket, S3's
  `spice+unix`, and the GL scanout.
- **Proxmox:** S3's `.vv` files, below.
- **Not tried:** another computer.

**Progress (2026-12-29, the same branch), sound and the microphone:**
- **The machine's sound** plays through the player RDP and VNC use (`session::sound::Output`
  over `crates/audio`), by the same rows: "Remote audio", "Audio buffer", "Sound delay". With
  "Play on remote computer" or "Do not play" its channel isn't opened. The library decodes
  (Opus), and is told how long until sound is heard, so that it shows video streams as late.
- **The machine's volume** is ours to apply: QEMU leaves it to a client. Its scale is a volume
  control's, the amplitude its cube, as virt-viewer has it: the same machine measured equally
  loud in both (-10.1 and -28.9 dBFS).
- **The microphone** ("Remote audio recording", off by default, asked about for a file from
  elsewhere) is open only while a program in the machine records. `audio::Recorder` records
  through PulseAudio's API, which PipeWire desktops serve, as FreeRDP does for RDP.
- **A sound channel that fails** is said in the log, and the session goes on without it.
- **Tried in the GNOME guest,** with an Intel HDA card and PipeWire there: a tone heard with
  no gap, the desktop's volume and mute followed, a tone recorded there with no gap; and the
  same with Proxmox's own sound device (`ich9-intel-hda`), through its proxy. A clip
  that flashes and beeps at once: the sound came 94 ms after the picture with video as a
  stream, 189 ms as plain drawing (the measuring's own delay in both); virt-viewer 108 and
  212.
- **Checks:** unit tests, and `spice-smoke.sh`'s case `sound`: a one-sector guest with a sound
  card (`tests/smoke/ses-sound.S`) that plays a tone, turns it down, and sends back what it
  records.
- **Not there:** the least delay a server may ask for (`min-latency`, for its video's bit
  rate). **Not tried:** a real sound card and microphone here,
  a slow network.

**Progress (2026-12-30, the same branch), reconnecting:** by VNC's rules and settings
("Reconnect if the connection is dropped", "Reconnect attempts"), told in the same words.
- **A broken connection is told from a closed one** by the channels' own sockets
  (`crates/spice/src/link.rs`): the library says "closed" of both. A session is brought
  back after a reset or a silence; one that the server closed has ended (the machine was
  shut down, or another viewer took it), and isn't made again. If a server closes one
  channel and resets another, it closed them.
- **A dead link** is noticed after nine seconds, by TCP's keepalive on each channel: the
  library waits for ever. A machine that stands still while its computer answers isn't
  noticed: SPICE's client has nothing to ask it.
- **The same library session connects again,** at once, then every three seconds. The
  server is reached first as for a first connection, so a certificate accepted before isn't
  asked about, and another one is. The password is the one held in the keyring; the library
  keeps none between connections. A password that came with a file which names its own
  authority is held for the session too now, though never saved.
- **What comes back:** the picture, the keyboard and mouse, and with the agent the window's
  size (the one it has by then) and the clipboard (what was copied meanwhile); sound that
  still plays there, and the microphone. What was typed meanwhile isn't replayed.
- **Proxmox:** a ticket is good for 40 seconds, so only an early break is made good. Later
  the proxy refuses it, which ends the session at once, with the advice to get a new file.
  (An answer of 401, 403 or 407 from any proxy is final.)
- **Checked:** `scripts/spice-smoke.sh back`: a reset through a relay, a network that goes
  silent (in a network namespace, which needs no root here), another viewer, and the
  settings; with TLS and a password. GNOME in a real guest whose network goes away for some
  fifteen seconds, on virtio and QXL (where GNOME doesn't take the window's size, with or
  without a break), with a tone playing there, and with a program there recording;
  Proxmox VE with a fresh ticket and a stale one.
- **Not checked:** a real network that goes away, a machine that moves to another host.

**Progress (2026-12-30, the same branch), several monitors:** "Use all my monitors",
"Monitors to use" and "Span the monitors" work as for RDP and VNC, by the app's own code.
- **A machine's displays are one desktop** (`crates/spice/src/displays.rs`), whether each is
  a channel of its own (virtio graphics; several QXL cards, as Windows guests have) or a
  part of one channel's picture (one QXL card, as Linux guests have).
- **With the agent** the machine gets our monitors as its displays. They are numbered from
  left to right, since guests lay them out in that order: the agent has no way to say where
  they lie. So monitors one above the other show right, but in the guest they are side by side.
  Those already on get their size first, then the others are switched on: Plasma keeps the
  old size, and overlaps them, otherwise.
- **Without it,** or where the machine doesn't take the layout within 2.5 s, its own
  displays go each on one of our monitors. With fewer displays than monitors the first
  monitors are used, and the log says so.
- **A display asked off isn't shown any longer,** whatever the server sends for it: QEMU
  goes on with a black picture of the same size and doesn't tell. The guest needs some
  four seconds to move its windows over.
- **A session on one monitor** shows the first display alone where the agent can switch the
  others off (left on by an earlier session, say), and all of them side by side where not.
- **Reconnecting** brings back all of them, or those that are wanted by then.
- **How a machine gets several displays** is its owner's setting: `max_outputs` of QEMU's
  virtio or QXL card, "heads" in libvirt, Proxmox's "SPICE dual monitor".
- **Checked:** `scripts/spice-smoke.sh displays` (a one-sector guest with two graphics
  cards, a real agent). GNOME and Plasma in a real guest, on virtio and on one QXL card
  with two outputs: two monitors, spanning, a monitor unplugged and back, a window
  afterwards; on virtio with GNOME also three monitors for two displays and a network that
  goes away; GNOME with two QXL cards, which keeps its own sizes there. Proxmox VE with
  its dual-monitor setting, through its proxy: two monitors, and one unplugged.
- **Known:** the library sometimes logs "decode: assertion 'image != NULL' failed" as the
  displays change right after connecting (2 of 18 such sessions with Plasma, none of 18
  with GNOME). The picture was right each time; the cause isn't known.
- **Not tried:** X11 desktops, more than two displays.

### S3. SPICE connections (weight 2)

- Its catalog rows (`spice ` prefix: TLS port, CA, host subject, proxy, video codec,
  image compression), the shared rows gaining SPICE, risk entries for plain (non-TLS)
  connections.
- `spice://host:port` and `spice+unix:///path` (local libvirt) in "Computer" and on the
  command line; `.vv` files opened directly (Proxmox's one-time tickets) and imported;
  Remmina's SPICE entries imported.
- An `ssh` jump (`ssh -W`), shared with VNC's V6 if that came first, for libvirt over
  SSH as virt-manager does.

**Progress (2026-12-29, the same branch): `.vv` files, and Proxmox with them.** Opened from
the file manager or as `rustytsc FILE`, a `.vv` file connects after the question every file
from elsewhere gets, which names its proxy and says when it brings its own certificate
authority. For SPICE and for VNC (without a proxy).
- **The file** becomes ours: `spice proxy`, `spice ca` (the PEM, on one line, no row in the
  dialog), `spice host subject`. A window unless it says `fullscreen=1`, as in virt-viewer.
- **Its password** never goes into a file or a command line: the app keeps it in memory and
  gives it once, when the session asks. A file with `delete-this-file=1` is deleted once its
  session has started, as virt-viewer does, and isn't imported or opened in the dialog:
  it is good for one connection.
- **Proxmox's "computer" is a ticket** (`pvespiceproxy:TIME:MACHINE:NODE:PORT::SIGNATURE`),
  good for 40 s, the password for 30. People see "machine 100 on pve"; it is in no list of
  recent computers. A stale one says to get a new file. Its proxy reads the ticket from the
  Host line of the CONNECT, not from the CONNECT itself.
- **The certificate** is checked with the file's authority alone, and against its subject
  instead of the host's name; one that fails is asked about, as elsewhere. Where someone
  else's file names an authority, a subject or a proxy, the question says each, no saved
  password is used and none is saved, and "Don't ask me again" isn't offered: the file
  could name any computer and vouch for whoever answers.
- **Its values are a GLib key file's:** `\\`, `\s` and the like are undone as GLib does,
  so a password or a subject with a backslash is what virt-viewer reads.
- **Tried with Proxmox VE 9.3.1** in a virtual machine here, one node: a machine without a system, and the
  GNOME guest above inside it, on VirtIO graphics (all of the guest's checks pass, its size
  too) and on QXL (all but GNOME's size, as everywhere). The file came from the API call
  the SPICE button makes (`pvesh create .../spiceproxy`), not from a browser.
- **Checks:** `spice-smoke.sh`'s case `proxy` (a proxy that wants the ticket as Proxmox's
  does), `launcher-smoke.sh`'s V3 and V4.
- **Not tried:** a cluster, where the proxy passes the connection on to another node; a node
  with a certificate of the user's own; oVirt's files; a file from a browser's download.

**Progress (2026-12-30): sockets, links and Remmina's entries.**
- **`spice+unix:///its/path`** is a machine's socket on this computer, in Computer, in a file
  and as a link. Nothing goes over a network, so nothing is said of encryption, "Require it"
  lets it through, and a saved password is used without a question. The path is kept to the
  letter, in remembered answers too.
- **`spice://` and `spice+unix://` links** from other programs open rustytsc, by the rules
  VNC's have: a link says where to connect and nothing more, and is asked about.
- **Remmina's SPICE profiles** are imported: address or socket, TLS required, clipboard,
  sound. Its certificate file, folder, smart card, proxy and "view only" are named as left
  out. Its compression and video codec come over too. Tried with a file that Remmina 1.4.43
  wrote.
- **Checked:** `spice-smoke.sh`'s case `socket`, unit tests.
- **Not tried:** a link clicked in a browser; a password on a socket; a machine with 3D acceleration on its socket;
  libvirt's machines without a listening port, which only libvirt itself can open.

**Progress (2026-12-30): compression, the video codec, and SSH (for VNC too).** S3 is done.
- **"Compression" and "Video"** (Experience, advanced) ask the server, on each display
  as it opens. One that can't be asked says so in the log. Empty leaves it to the server.
  They are asked once the display has a picture, not as its channel opens: libspice-server
  0.16.0 crashes, and the machine with it, if it is asked for a codec before that while a
  video plays (its process ends with a segmentation fault). Not reported to its makers.
- **"SSH tunnel"** (Network, advanced; `user@computer:port`) takes a VNC or SPICE connection
  through another computer. The system's own `ssh` does it, with its settings, keys and
  known computers (`crates/session/src/tunnel.rs`, `crates/remote/src/tunnel.rs`). Not
  `ssh -W`, which carries one connection where SPICE needs several, but `ssh -N -L` with
  sockets in a private folder: no port listens here.
- **ssh's questions** (a new computer, a password, a passphrase, a code) come in rustytsc's
  dialogs, or on the terminal. The answers aren't saved, so a tunnel made again asks again.
  A key in the agent asks nothing; the Flatpak is let to the agent for it.
- **Only the user's own files** may name one. From a file of someone else's no ssh is
  started, the question before connecting says so, and an imported entry's note names it.
- **Encryption:** where the SSH computer is the server's own (`localhost`, or a socket
  there), the session counts as protected; else it is unencrypted from there on, and that is
  said. Saved passwords are kept apart by the tunnel they go through.
- **Remmina's VNC and SPICE profiles** bring their SSH tunnel. (RDP's too since 2026-12-31,
  when RDP connections could go through one: STATUS.md.)
- **Limits:** SPICE goes through one only to a port without TLS (the library refuses TLS on a
  socket). Not together with a SPICE proxy.
- **Checked:** `spice-smoke.sh`'s cases `packing` and `tunnel`, `vnc-smoke.sh`'s section on
  tunnels, both with a stand-in for ssh; the real ssh against the test Proxmox's sshd (a new
  computer, a key with a passphrase, wrong passwords, a changed key, a tunnel that breaks);
  the launcher's dialogs by eye.
- **Not tried:** a code from a second factor; a jump on another computer.

### S4. SPICE redirection (weight 2)

- **USB:** usbredir, under the same "USB devices" setting and picker as RDP's
  redirection (one row, both protocols), with the same udev rule.
- **Folders:** the WebDAV channel, under the same "Drives" setting as RDP's.
- Smart cards only once RDP has them (M4), on the same setting.

**Progress (2026-12-30): folders, USB devices and pasted files.** The rows, the picker and
the question for a file from elsewhere are RDP's.
- **Folders:** the library serves one folder over WebDAV. One that is shared is served
  itself; several are attached to the virtual folder at the top of its server, each under
  its own name. One that is to have another name (`work(/srv/x)`, "Removable media", a
  second `data`) is inside a folder of that name. A removable drive's folder comes once it
  is there. (They were links in a private folder first: libphodav follows none since 3.1,
  a security fix, and answered 403 in the Flatpak; Arch has that version too. A link
  inside a shared folder can't be opened there either.) Without the setting the channel
  isn't opened. No port listens here. The machine needs the channel
  `org.spice-space.webdav.0` and spice-webdavd.
- **USB devices:** each one plugged in is offered to the session, which says whether the
  machine gets it (by the device itself, not only its place, which another may have taken).
  The library takes it through its own helper, by the desktop's rules (polkit), so no udev
  rule is needed. The machine needs a "USB redirection" device for each; without one the log
  says so.
- **Pasted files** (S6's): the agent takes files but can't ask for them, so Ctrl+V or
  Shift+Insert in the session sends those copied here, unless something newer was copied in
  the machine. Never because the machine asks. They land in its Downloads folder or on its
  desktop, which a notice says. Files only, no folders, and only from here to the machine:
  files copied in the machine don't come here (shared folders do that). A paste from the machine's own menu
  doesn't count. An agent without a Downloads folder refuses, and the reason is shown.
- **Checked:** `spice-smoke.sh`'s cases `folders` (a stand-in for spice-webdavd,
  `tests/smoke/webdav.py`) and `files` (the real agent). A real GNOME guest took two pasted
  files, 30 MB, unchanged. The real spice-webdavd in that guest: lists, reads (40 MB,
  unchanged) and writes, and the desktop mounts it. USB with the library's emulated CD drive and QEMU, by a test run by
  hand (`a_usb_device_is_handed_over`): handed over, and given back at the end.
- **Known:** the library's WebDAV server, with a newer GLib than it was made for, writes
  "GFileInfo created without etag::value" to the log for each file. It answers all the same.
- **Not tried:** a real USB device, and the desktop's question for it; removable
  drives; Windows as the guest.

### S5. Tests, smoke and docs (weight 1)

- **Unit:** the wrapper's conversions (clipboard, keys, the `.vv` reader with its trust
  checks), from fixtures.
- **Smoke in CI:** QEMU with `-spice` and a QXL display, no guest OS: the firmware's
  screen gives a known picture, keys reach the firmware's menu, TLS and the ticket
  password are checked; a second run with a tiny Linux guest with spice-vdagent, if the
  runner's time allows (no KVM there: it is slow), for resize and the clipboard.
- **Live cases** on a libvirt VM and a Proxmox console: sound, USB, folders, several
  monitors, the proxy.
- **Docs:** the wiki's protocol lines and option pages, README, Roadmap.

### S6. Ahead of the others (weight 2)

The rest of "SPICE: what we add": GPU video decoding through GStreamer's hardware
decoders, relative mouse in server mode, file paste through the agent (done, see S4),
auto-reconnect (done),
`scripts/compare-spice.sh` against remote-viewer and Remmina. The dmabuf scanout for local
3D VMs is left: on this computer's NVIDIA card QEMU hands over no picture, so it needs an
Intel or AMD one.

**Progress (2026-12-30): decoding on the graphics card, and the comparison.** S6 is done, but
for the dmabuf scanout.
- **Decoding on the graphics card doesn't happen by itself on an NVIDIA card** (spice-gtk
  0.42, libspice-server 0.16.0, GStreamer 1.28, an RTX 4070 Ti; Remmina the same with H.264).
  The library plays video through GStreamer, which picks the card's decoders for a file. In a
  session it passes them over:
  - VP8 comes in 4:2:0, which the card takes, but the library announces it without its size,
    and GStreamer only considers the card's decoders, which have limits, where that is known.
  - H.264 and VP9 come in 4:4:4: the server converts the screen to whatever its encoder
    takes, and that is the format that keeps coloured text sharp. In
    these two codecs the card refuses it. (RDP's AVC444 isn't such a stream: it is two of
    4:2:0, which we combine.)
  - H.265 in 4:4:4 the card does decode, but this server sent MJPEG when asked for H.265. Its
    library names only Intel's encoders for it (msdk, vaapi), not x265 or NVIDIA's; not tried
    on a host with an Intel card.
  - On plain VGA the server sends strips 32 pixels wide; the card takes 48 and up.
  - MJPEG, the server's usual choice, the library decodes itself, on the processor.

  For Intel cards the library has a way of its own, which names the decoder (read in its
  source, not tried).
- **It can be had for VP8** (a prototype, not built in): with the size added to what the
  library announces, `nvvp8dec` decodes a real session's video, and the picture is right.
  That alone saves nothing: the colours are still converted on the processor. By
  `gst-launch-1.0`, processor time a frame, 240 frames, start-up included:

    | VP8 | 1920x1080 | 3840x2160 |
    |---|---|---|
    | Decoded and converted by the processor | 3.1 ms | 6.8 ms |
    | Decoded by the card, converted by the processor | 3.2 ms | 10.4 ms |
    | Decoded by the card, converted by OpenGL, copied back | 3.7 ms | 3.7 ms |

  The last row is mostly OpenGL's start, about the same at both sizes, so a longer video
  gains more.
- **Measured again in real sessions (2026-12-30), and left out: the user's decision.** GNOME at 1920x1080, a
  1080p film over the whole screen, Proxmox VE 9.3's QEMU 11.1.3 with libspice-server 0.15.2,
  1 Gbit/s, drawn in shared memory; the session's processor time, as part of one core:

    | | QXL | virtio |
    |---|---|---|
    | MJPEG by the processor (the server's usual choice) | 12 to 14 % | 44 % |
    | VP8 by the processor | 23 % | 87 to 93 % |
    | VP8 by the card (prototype) | 13 % | 158 %, and a broken picture |
    | H.264 (4:4:4) by the processor | 31 % | not measured |

  - *Only QXL can gain.* On every other card QEMU sends the screen as strips 32 pixels wide
    (measured on virtio: 50 streams at once, 32x1080 each), and the card takes 48 and up.
    And QEMU sends video at all only when told to: `streaming-video` is off by default.
  - *It needs no OpenGL.* What made the first prototype save so little was GStreamer's own
    conversion from the card's NV12 to BGRx (2 ms a frame at 1080p). By way of I420 it is quick:
    decoded and converted in 1.1 ms a frame instead of 4.8 (4K: 4.1 instead of 8.6; with
    OpenGL 2.8 and 2.7).
  - *VP8 on the card costs what MJPEG costs without it.* It gains only for those who choose
    VP8 for its size: 5 MB for 9 s of this film, where MJPEG took 34.
  - *H.264 in 4:4:4 the card can't decode at all:* FFmpeg, asking NVDEC directly, is refused as
    well ("Hardware is lacking required capabilities"). It is one stream in 4:4:4, so there is
    nothing to split as with RDP's AVC444. The same goes for VP9, whose decoder takes
    profiles 0 and 2 only.
  - How it could be built: the library hands its pipeline to a program only for surfaces in
    "streaming mode", but GStreamer takes decoders that a program registers. One of ours for VP8
    could read the size from the first picture, and give strips and failures to `vp8dec`.
- **`scripts/compare-spice.sh`** plays a film and answers keys in a one-sector machine
  (`tests/compare/film.S`), and measures each viewer as `compare-vnc.sh` does. 10 s a run,
  one run each, 1280×720, on this computer, drawn in shared memory:

    | | rustytsc | remote-viewer 11.0 | Remmina 1.4.43 |
    |---|---|---|---|
    | Film as pictures: frames a second | 29.9 | 30.1 | 30.1 |
    | Film: processor | 39.8 % | 45.1 % | 43.5 % |
    | Film: from a key to its picture, half within | 79 ms | 149 ms | 144 ms |
    | Text: frames a second | 29.9 | 30.0 | 30.1 |
    | Text: processor | 18.5 % | 27.1 % | 26.9 % |
    | Quiet: processor | 0.1 % | 0.5 % | 0.5 % |
    | Quiet: from a key to its picture, half within | 31 ms | 134 ms | 134 ms |
    | Film at 10 Mbit/s: frames a second | 2.1 | 3.3 | 2.3 |

  - All three use the same library, so what differs is the drawing and the waiting around it. At
    10 Mbit/s all are poor: too few frames and keys to call one the better.
  - With OpenGL done by the processor (no graphics card) rustytsc takes twice the time for
    the film; `--renderer=shm` is the better choice on such a computer.
  - An earlier round without Remmina gave the same picture (film 41.6 and 45.8 %).
- **Film sent as video isn't compared:** the results jump about for every viewer (5 to 30
  frames a second in the same run made again). The server turns to video for some connections
  only, and the library drops frames that come late, which it can't make up for when no
  sound plays.
- **Striped pictures on a slow link come from the server:** see the next progress note.

**Progress (2026-12-30): slow connections.** Measured with `scripts/compare-spice.sh --links`
(new: one link that all channels share, with a delay, in a network of its own) and a small
client that counted the server's messages. What was built from it is in the next note.
- **A 1080p desktop: slow links are slow in every viewer** (GNOME 50 on virtio at 1920x1080,
  Proxmox VE 9.3's QEMU 11.1.3 with libspice-server 0.15.2, each viewer full screen and drawing
  in shared memory). *Mixed*: a 720p video beside a terminal that prints 10 lines a second.
  *Full*: a 1080p video over the whole screen. The video pans over a photo at 30 frames a
  second. Two runs of 11 s each, their mean: frames a second / from a key to its picture, half
  within / processor:

    | | rustytsc | remote-viewer 11.0 | Remmina 1.4.43 |
    |---|---|---|---|
    | Mixed, 10 Mbit/s, 30 ms | 3.1 / 782 ms / 5 % | 2.9 / 840 ms / 21 % | 3.1 / 827 ms / 19 % |
    | Mixed, 50 Mbit/s, 20 ms | 3.1 / 979 ms / 6 % | 3.1 / 1006 ms / 20 % | 3.1 / 1005 ms / 20 % |
    | Mixed, 1 Gbit/s, 1 ms | 22.9 / 107 ms / 45 % | 22.9 / 187 ms / 57 % | 23.3 / 195 ms / 58 % |
    | Full, 10 Mbit/s, 30 ms | 7.8 / 490 ms / 9 % | 8.2 / 645 ms / 24 % | 7.4 / 592 ms / 24 % |
    | Full, 50 Mbit/s, 20 ms | 5.9 / 811 ms / 16 % | 5.5 / 1014 ms / 32 % | 5.6 / 1010 ms / 33 % |
    | Full, 1 Gbit/s, 1 ms | 25.7 / 113 ms / 96 % | 22.3 / 215 ms / 96 % | 22.8 / 192 ms / 96 % |

  - *50 Mbit/s is no better than 10*, and for the full screen it is worse: the server takes it
    for fast, so it sends photos without loss instead of as JPEG, and lets half as many messages
    be on their way (40, not 80). The mixed desktop used 18 of the 50 Mbit/s.
  - What rustytsc has over the others here is the time to a key's picture (little on a slow
    link, about half on a fast one) and a quarter to a half of their processor time on slow
    links. Its frames are theirs.
  - At 1 Gbit/s a full-screen video keeps one processor core busy in all three.
  - The scripts: `~/.cache/rustytsc/desktop-probes/spice-1080p` on the development machine.
- **Where only a small part of the screen moves, rustytsc is ahead.** Proxmox VE 9.3's own QEMU 11.1.3 with
  libspice-server 0.15.2, plain VGA, a film in a 320x240 window beside a page, keys pressed
  meanwhile; medians of three runs of 12 s; the colours are right in all three:

    | | rustytsc | remote-viewer 11.0 | Remmina 1.4.43 |
    |---|---|---|---|
    | 10 Mbit/s, 30 ms: frames a second | 22.5 | 20.5 | 20.3 |
    | From a key to its picture, half within | 134 ms | 224 ms | 226 ms |
    | Processor | 5.6 % | 21.8 % | 23.2 % |
    | 3 Mbit/s, 60 ms: frames a second | 12.0 | 10.2 | 10.2 |
    | From a key to its picture, half within | 383 ms | 437 ms | 470 ms |
    | Processor | 2.5 % | 15.4 % | 16.2 % |

- **libspice-server 0.16.0's JPEG is broken: a known fault of the server's.** Where it takes a
  connection for slow (under 10 Mbit/s as it measures it, and distance counts: 100 Mbit/s at
  80 ms is slow too), photos and films go out as JPEG, and its encoder is given 32-bit pixels
  as if they were 24-bit (`jpeg-encoder.c`: the right format is set, then overwritten).
  A quarter of the columns are missing and the rest have wrong colours, in every viewer.
  Seen on plain VGA; the server's JPEG goes out on virtio and QXL as well, and the encoder
  doesn't know the card. 0.15.2 has it right. A fix was sent to the spice-devel list.
- **No workaround for it (the user, 2026-12-30):** slow connections are supported with servers
  whose JPEG is right. Asking for GLZ instead was built, tried and taken out: the colours are
  right on 0.16.0, but a film's pieces weigh 12 times as much (68 KB for 5.7), which working
  servers would have paid for. With 0.16.0, "Compression" set to GLZ or LZ4 does the same by
  hand, or `jpeg-wan-compression=never` on the server.
- **What the machine's graphics card does** (GNOME 50, server 0.16.0; a terminal that prints 30
  lines a second, and a film of 30 frames a second in 640x360; how often a point of it is drawn
  anew, one run of 8 s each):

    | | Plain VGA | virtio | QXL |
    |---|---|---|---|
    | Terminal: pieces, and KB, for one refresh | 1120, 234 | 1120, 233 | 1, 10.6 |
    | Terminal: refreshes a second at 10 Mbit/s, 30 ms | 1.9 | 1.9 | 28 |
    | at 1 Gbit/s | 15 | 15 | 28 |
    | Film: KB for one refresh at 10 Mbit/s | 105 | 107 | 255 |
    | Film: refreshes a second at 10 Mbit/s, 30 ms | 10.4 | 10.5 | 4.8 |
    | at 1 Gbit/s | 26 | 26 | 31 |

  - *virtio and VGA* go through QEMU's `ui/spice-display.c`. It compares the screen with a copy
    in blocks 32 pixels wide, and each run of changed rows in a block is a drawing of its own
    (`qemu_spice_create_update`); nothing puts neighbours together, and no option changes it. A
    line of text is about one piece for every 32 pixels. The server lets 80 messages be on
    their way, so 1100 take 14 round trips; and so small, they hardly pack.
  - *QXL's* own driver in the machine sends one picture around all that changed, with the parts
    as a clip list (`qxl_draw_dirty_fb`). GLZ then finds the last page in it, a line higher up.
  - *Films* are the other way round: QXL's picture is the whole screen each time (1024x768
    there, 1280x800 on the others), mostly packed without loss, where the others' pieces of film
    go as JPEG. (A film that covers the screen: not tried.)
  - So a Linux machine for text is better off with QXL, on a slow connection above all. It is
    QEMU's doing, the same for every viewer; only QEMU could join the pieces.
  - *virtio with 3D* (`gl=on`) doesn't cut the screen up: the viewer's own computer is handed
    the picture by the graphics card (`spice+unix`), and since QEMU 10.2 with libspice-server
    0.15.3 or newer a remote one gets the whole screen as H.264, up to 30 a second unless
    `max-refresh-rate` says otherwise (read in both sources; older servers refuse a port with
    `gl=on`). Not seen working: on this computer's NVIDIA card QEMU says "failed to get fd for
    texture" and nothing is sent, which may be all there was to "shows no picture" under S2. To
    be tried on an Intel or AMD card.
- **Tried, and of no use:** another packing for text (the server's own choice is the lightest);
  less on its way, by a small receive buffer (VGA: a key took 383 to 395 ms without, 393 to 432
  ms with; virtio: no difference either); acknowledging more often (the server stops sending).
- **Not tried:** a real distant server; QXL with a small receive buffer as seen on the screen;
  films on QXL at 2 Mbit/s; Windows.

**Progress (2026-12-30): faster over distance.** What the measurements above led to, both in
rustytsc alone.
- **A distant server is met calmly** (`crates/spice/src/link.rs`, `Link::meet`). The server
  tests the connection as a session starts, with 256 KB on the main channel, and calls it slow
  under 10 Mbit/s. What it then does suits every distant connection: photos and films as JPEG,
  and 80 messages on their way, not 40. So where the server is 5 ms away or more, that
  channel's receive buffer is kept small until the first picture, and the test takes 0.3 s.
  Text and drawings are still exact. Nearer servers are left to judge for themselves.
- **The same through an SSH tunnel** (`crates/session/src/beside.rs`): each channel goes by a
  socket of rustytsc's before `ssh`'s, which holds the test back for 0.3 s where the server is
  5 ms away or more. Nothing is run on the SSH computer for that.
- **A script beside the server, through SSH** (`beside.sh`; "Speed up through the SSH computer
  (experimental)", `rustytsc ssh helper`, **off by default: the user, 2026-12-30**).
  [SSH-HELPER.md](SSH-HELPER.md) says what it does and needs, and shows it.
  - It confirms the display's messages to the server at once, so the 80 no longer count.
    rustytsc measures the connection and tells it how much may be on its way: what is carried in
    the round trip and 60 ms. `ssh` packs the stream (`Compression=yes`), and runs the script
    through the connection that is there (`-M`, `-S`).
  - *Why bash:* it was Python first, and the bare images of Debian, Ubuntu, Fedora and Arch have
    none. All four have bash; Debian and Ubuntu have Perl, Fedora and Arch GNU awk.
  - *Counting is the hard part:* up to 17,000 messages a second, with zero bytes in them. `od`
    and awk took 70 % of a core, and `od` kept back its last bytes, at which the server waited
    for ever. Perl, or awk on lines that end at zero bytes (every length ends with one), take
    0.3 to 1.9 % and 1.3 to 10 %. Debian's own awk (mawk) can't, but Perl is always there.
  - *Tried against a strict server:* 1,440 short sessions with Perl and 180 with GNU awk, none of
    which waited for ever or left anything running.
- **Measured** as the 1080p table above, all in the same rounds: frames a second / from a key to
  its picture, half within / processor:

    | | rustytsc | rustytsc with the helper | remote-viewer 11.0 | Remmina 1.4.43 |
    |---|---|---|---|---|
    | Mixed, 10 Mbit/s, 30 ms | 3.1 / 748 ms / 5 % | 6.3 / 460 ms / 14 % | 3.0 / 831 ms / 18 % | 3.0 / 822 ms / 19 % |
    | Mixed, 50 Mbit/s, 20 ms | 5.1 / 344 ms / 8 % | 28.2 / 111 ms / 33 % | 3.1 / 1010 ms / 21 % | 3.0 / 1010 ms / 21 % |
    | Mixed, 1 Gbit/s, 1 ms | 22.6 / 94 ms / 46 % | 27.8 / 82 ms / 27 % | 22.3 / 195 ms / 59 % | 22.8 / 184 ms / 59 % |
    | Full, 10 Mbit/s, 30 ms | 7.7 / 528 ms / 9 % | 8.3 / 542 ms / 13 % | 7.8 / 592 ms / 22 % | 7.2 / 566 ms / 22 % |
    | Full, 50 Mbit/s, 20 ms | 27.0 / 122 ms / 33 % | 29.0 / 107 ms / 43 % | 5.6 / 1022 ms / 30 % | 5.9 / 1026 ms / 30 % |
    | Full, 1 Gbit/s, 1 ms | 25.5 / 110 ms / 94 % | 29.2 / 85 ms / 34 % | 23.7 / 200 ms / 95 % | 23.8 / 200 ms / 96 % |

  (With the helper as it was in Python. The script does the same: 6.5, 28.4 and 28.2 a second
  for the mixed desktop, 8.6, 28.8 and 28.8 for the full screen.) A tunnel without it: 3.0, 5.1
  and 22.3, and 8.1, 26.6 and 25.2. Both by a stand-in for `ssh` over the shaped link, packed as
  `ssh` does. The real `ssh`, with the test Proxmox's server, was tried for its working, not its
  speed.
- **With libspice-server 0.16.0** distant connections over 10 Mbit/s now get its broken JPEG too,
  which they didn't before: "Compression" set to GLZ or LZ4 keeps the pictures right.
- **Tried, and left:** LZ4 on a fast network halves our processor time but takes 930 Mbit/s of a
  gigabit, for no more frames.
- **Checks:** unit tests, and `spice-smoke.sh`'s case `tunnel` (the script, neither Perl nor
  awk, no commands allowed, nothing left running).
- **Not tried:** a real distant server; the helper with Windows, or QXL.

**Progress (2026-12-30): Windows 11 as the guest,** in QEMU on this computer, tried by the
user with the SPICE guest tools and the latest virtio-win drivers.
- **Works:** one display and two (QXL), its size, text copied out, a file of 3.4 MB pasted in,
  sound.
- **Found and fixed: no pointer showed with two QXL cards** (the user: it works now).
  The card that the pointer isn't on is given each new shape too and hides it at once, and we
  took that for the whole desktop. Each display's pointer is kept apart now, and one that
  moves is shown again (`crates/spice/src/pointers.rs`). Checked by `spice-smoke.sh`'s case
  `pointers`, which puts in what the cards were seen to say, and in a GNOME guest with two
  displays.
- **Known:** the first start with a second card stayed black, in the SPICE library alone too;
  after a restart of the machine both displays came. The cause isn't known.
- **"Not encrypted" is shown for a machine on this computer too:** the user's choice,
  2026-12-30. (Not for its local socket.)
- **Not tried:** shared folders and USB devices there.

### What SPICE won't have

RemoteApp, printers, cameras, the RD Gateway: SPICE has none of them. It does have USB,
folders and sound, which VNC lacks: in the same rows RDP uses.

## Other protocols

| Protocol | For | How | Size | Recommendation |
|---|---|---|---|---|
| SPICE | libvirt, Proxmox and oVirt VMs | spice-client-glib (see "SPICE, after VNC") | about 14 | Yes, after VNC |
| SSH, Telnet | Shells | A terminal widget (VTE) in the app's tabs | about 8 | No: not a remote desktop |
| X2Go, NX | Linux desktops | Proprietary or poorly documented stacks | large | No |
| Moonlight / Sunshine, RustDesk, Parsec | Games, remote support | Their own clients exist and are better at it | large | No |
| Waypipe | One Wayland app over SSH | Runs outside us; nothing to draw | small | No |
| X11 through SSH | One X11 program of another computer | `ssh -X` shows it through the desktop's Xwayland, without us; in our windows it would take an X server of our own | large | No (looked at again 2027-01-01, below) |
| xpra | Single X11 programs, kept running | Documented, GPL server; a second RemoteApp of its own | large | No: the server project's RemoteApp would do it with the windows we have |

**X11 through SSH, measured** (2027-01-01, a headless X server behind a simulated delay; no
bandwidth limit, no graphics card): until a program's window is there, at a round trip of 0,
20 and 50 ms: xterm 0.07, 5.3 and 13.0 s; Kate 0.13, 1.4 and 3.4 s; a GTK 4 dialog 0.3, 3.2
and 7.8 s; GNOME Text Editor 0.3, 5.4 and 12.8 s. GNOME 50 has no X11 session any more, and
Debian's and Ubuntu's `ssh -X` gives the other computer's programs the whole X display.

**Worth more, and no new protocol:** Azure Virtual Desktop and Windows 365 (RDP through
Microsoft's broker; FreeRDP has the gateway, and what is left is the sign-in's page and the
list of desktops; needs an account to test with), and the Hyper-V console (port 2179, FreeRDP's
`/vmconnect`; `pcb` is left out of files today; needs a Hyper-V host).

## Order and size

After 1.0: V1, then V2 (the RFB crate needs nothing from the session, and it is what
checks V1's shape, after the fact: the user, 2026-12-21), then V3, V4, V5 and V6, about 19 in all, with V7 as patch
merges after. Then SPICE: S1 to S6, about 14. V1 isn't done before 1.0: M4 and M5 still
change the RDP code it would move.

Each phase lands as minor versions (semantic versioning: PLAN.md, "Versions"): VNC
and SPICE are features added, so 1.x.0, not a new major version.

## Risks

- **Keys:** keysym-only servers (x11vnc, many Windows servers) map keys through the
  server's own layout; a mismatch types wrong characters. The extended key event avoids
  it where offered; the docs say which servers do.
- **Security:** plenty of VNC servers offer only VNC authentication or none. The warning
  must be clear without nagging, and the default refuses None unless the file allows it.
- **Scope:** VNC users will ask for Remmina's other features. The Capabilities value and
  "What VNC won't have" are the answer, in the wiki too.
- **One interface, three protocols:** a setting that means slightly different things per
  protocol (the window's size: resize the remote desktop, or scale the picture) tempts a
  row per protocol. The rule is one row, with a tip line saying how each protocol does it,
  as "No effect here:" lines do today.
- **Servers differ in what they offer:** most of "what we add" for VNC depends on
  extensions only some servers have (QEMU's, TigerVNC's). Each falls back to the plain
  protocol, the overlay shows which extensions the server confirmed, and the wiki lists
  the common servers and what each gives.
- **SPICE packaging:** spice-gtk in the Flatpak adds modules to build and keep current,
  and its codecs to vet; CI's flatpak job grows. Loading it at run time keeps the .deb
  and .rpm installable without it.
- **Maintenance:** each protocol adds to the smoke matrix; VNC's and SPICE's runs are
  cheap (Xvnc and QEMU need no Windows), so the cost is mostly in the live cases.
