# rustytsc

A Wayland-native Remote Desktop (RDP) client for Linux. The name is a nod to Windows'
`mstsc.exe`, which it is made to match (and exceed!), with every feature that can work on
Linux. It is written in Rust on top of [FreeRDP 3](https://github.com/FreeRDP/FreeRDP).

![rustytsc: Wayland-native Remote Desktop for Linux, made to match (and exceed!) mstsc](docs/images/banner.png)

<sub>The remote desktops in these pictures are made up, drawn for them; everything around
them is rustytsc as it runs.</sub>

- **A connection manager for many servers:**
  - connections in groups and subgroups, with settings inherited down the groups;
  - a search, drag and drop, and sessions in tabs or windows of their own;
  - everything kept in one encrypted file (AES-256-GCM), unlocked by your desktop keyring
    or a password;
  - imported from folders of `.rdp` files, and exported with a password.
- **Drawn on the GPU:**
  - the graphics pipeline runs in OpenGL ES;
  - H.264 video is decoded by NVDEC or VA-API, with a software fallback;
  - full screen video takes about 12% of one CPU core, against 47% with FreeRDP's own
    drawing.
- **Sharp at any scale:**
  - the remote desktop is drawn 1:1 with your screen's pixels, at 200% or a fractional
    125%, so it is never blurred;
  - Windows gets each monitor's scale, so text is the same size as local text.
- **mstsc's features:**
  - full screen on the monitors you pick;
  - RemoteApp programs in windows of their own;
  - `.rdp` files opened, edited and saved as they are.

## Why

I remote into Windows servers all day, every day, and that is the number one reason I
haven't switched to Linux for good. RDP has been around for more than 25 years and is
fully documented, and Linux has good clients. None of them does everything mstsc does
for the way I work:
- a manager that keeps a lot of servers in order, safely;
- rendering on the GPU;
- a sharp picture on a scaled screen;
- full screen across several monitors on Wayland;
- RemoteApp programs in windows of their own;
- `.rdp` files as they are.

FreeRDP does the protocol's heavy lifting, and rustytsc is built on it. This project is
my attempt to close the rest of the gap.

## How it compares

All of these clients build on FreeRDP, as rustytsc does. What each one does, as of
December 2026, from each project's source and release notes (links below). Corrections
are welcome.

| | **rustytsc 0.86** | Remmina 1.4.44 | xfreerdp 3.35 | GNOME Connections 51 | KRDC 26.12 |
|---|---|---|---|---|---|
| Runs natively on Wayland | **Yes (GTK4)** | Yes (GTK3) | No, through XWayland [^sdl] | Yes (GTK3) | Yes (Qt 6) |
| Full screen on several monitors | **Yes, with the monitors you pick, or spanned** | Yes, since 1.4.44 | Yes | No | Yes, since 26.12 |
| RemoteApp, each program in a window of its own | **Yes** | No | Yes (X11 windows) [^sdl] | No | No |
| Draws on the GPU | **Yes (OpenGL ES), H.264 decoded on the GPU** | No | No [^sdl] | No | No |
| H.264 video (AVC420/AVC444) | **Yes** | Yes | Yes | Yes | Yes |
| `.rdp` files | **Open, edit and save in place, unknown settings kept** | Import and export | Open | No | Open (some settings) |
| RD Gateway | **Built, not tested yet** | Yes | Yes | No | Yes |
| Connection manager, tabs | **Yes: nested groups with inherited settings, tabs, encrypted** | Yes, tabs | No | Yes, one session at a time | Yes, tabs |
| USB devices, drives, microphone | **Yes, yes, yes** | Yes, yes, yes | Yes, yes, yes | No, no, no | No, yes, with playback |

[^sdl]: FreeRDP also has `sdl-freerdp`, a client on SDL3 that runs natively on Wayland and draws through SDL's renderer. Its RemoteApp support is new (3.32) and still marked experimental.

Sources:
- Remmina:
  - [multi-monitor rewrite](https://gitlab.com/Remmina/Remmina/-/commit/af740ab5f3004aaa3164e4b61b02c34c11ec33cb);
  - [RemoteApp channel unused](https://gitlab.com/Remmina/Remmina/-/blob/v1.4.44/plugins/rdp/rdp_channels.c#L63);
  - [software drawing](https://gitlab.com/Remmina/Remmina/-/blob/v1.4.44/plugins/rdp/rdp_plugin.c#L1822).
- FreeRDP:
  - [ChangeLog](https://github.com/FreeRDP/FreeRDP/blob/3.35.0/ChangeLog);
  - [SDL RemoteApp](https://github.com/FreeRDP/FreeRDP/pull/13133).
- GNOME Connections:
  - [gtk-frdp session](https://gitlab.gnome.org/GNOME/gtk-frdp/-/blob/master/src/frdp-session.c);
  - [files it opens](https://gitlab.gnome.org/GNOME/connections/-/blob/51.0/src/application.vala#L157).
- KRDC:
  - [multi-monitor](https://bugs.kde.org/show_bug.cgi?id=503187);
  - [`.rdp` settings read](https://invent.kde.org/network/krdc/-/commit/23ff7258);
  - [gateway](https://invent.kde.org/network/krdc/-/commit/70d6bbfb);
  - [the session](https://invent.kde.org/network/krdc/-/blob/v26.12.0/rdp/rdpsession.cpp).

## A note on how this is made

**This project is entirely vibe coded with [Claude](https://claude.com/claude-code).**
I'm a C# developer and have never written anything in Rust myself. Claude writes the
code, the tests and the docs. I decide what to build, test every feature live against
real Windows hosts, and report what works and what doesn't. Read the code with that in
mind, and please report bugs, especially security ones.

## Status

Early development, version **0.86.0** (about 86 % of the whole project by the 2026-12-18 count). **M0 to M3 are done; M4 (redirection), M5 (enterprise) and M6 (the app: P1 to P6 done) are in progress.** The minor version is the share done, recounted and tagged at each finished milestone (see [Versions](docs/PLAN.md#versions)).
- **Today:** you can connect to a Windows host in a window or fullscreen, on one or several monitors, with GPU rendering and H.264 video, keyboard, mouse and cursors. Sound, the microphone, the clipboard (text, HTML, RTF, images and files), drives, printers, cameras and USB devices are redirected. Remote programs can run in windows of their own (RemoteApp). `rustytsc` is the app: mstsc's dialog with every setting, an encrypted connections directory, and a connection manager whose connections open in tabs or in windows of their own.
- **Still needed:** a few pieces of the app, publishing on Flathub, smart cards, the RD Gateway and enterprise sign-in; some features are built but still need a check on a Linux desktop without WSL (see "To do").

| Milestone | Scope | Status |
|---|---|---|
| **M0: Foundation** | Cargo workspace, vendored FreeRDP build, `freerdp-sys` bindings, safe `freerdp` wrapper, `.rdp` parser/writer, monitor layout logic | ✅ Done |
| **M1: First pixels** | Wayland window, NLA logon, EGL/GLES rendering (shm fallback), keyboard and mouse, server cursors, text clipboard, certificate and credential prompts, mstsc-style CLI | ✅ Done |
| **M2: mstsc fullscreen** | One fullscreen surface per monitor, `multimon`/`span`/`selectedmonitors`, HiDPI and fractional scaling, hotplug through DISPLAYCONTROL, shortcut capture, connection bar with statistics overlay, `/l` | ✅ Done. Left: a bare-metal check of HiDPI, fractional scaling and shortcut capture |
| **M3: Acceleration** | GPU graphics pipeline, H.264 color conversion and decoding on the GPU, frame pacing, relative mouse | ✅ Done. Left: zero-copy H.264 and relative mouse, on bare metal |
| **M4: Redirection** | Audio playback and microphone, rich clipboard and file copy, drives, printers, smart cards, USB, cameras, touch and pen | 🚧 Left: smart cards, serial ports, touch and pen, a native PipeWire output, location from GeoClue |
| **M5: Enterprise** | RD Gateway, Kerberos/KDC proxy, Entra ID (AAD) sign-in, RemoteApp, signed `.rdp` files, libsecret credential storage, auto-reconnect | 🚧 Left: RD Gateway (built, untested), Kerberos against a real KDC and the KDC proxy, smart card logon, Entra ID, transparency for RemoteApp's layered popups |
| **M6: App and packaging** | GTK4 connection dialog with mstsc's tabs, Save As `.rdp`, connections directory and manager, sessions in tabs, Flatpak, deb/rpm, CI | 🚧 Left: relative mouse in a tab (bare metal); publishing the packages (releases, Flathub) |

Details: [docs/PLAN.md](docs/PLAN.md) (design), [docs/STATUS.md](docs/STATUS.md) (where it stands and what is left; finished work in [docs/archive](docs/archive)), and [docs/LIVE-TESTS.md](docs/LIVE-TESTS.md) (the live test suite, with results in [docs/live-results](docs/live-results)).

## Features: working

Everything here was tested live against a Windows 11 host on WSLg, unless it says otherwise.

### Display

<p>
  <img src="docs/images/window.png" width="49%" alt="A session in a window of its own">
  <img src="docs/images/fullscreen.png" width="49%" alt="Full screen, with the connection bar">
</p>

- **Windowed** sessions with standard borders and title bar. The compositor draws them where it can; otherwise we draw them, GNOME style.
- **Fullscreen** with mstsc's connection bar:
  - "user @ server";
  - pin, minimize, restore and close;
  - it slides away when unpinned, and can be dragged sideways.
- **Ctrl+Alt+Enter** toggles fullscreen; the window comes back where the compositor places new windows.
- **Dynamic resolution:** the remote desktop follows the window's size, in device pixels, without reconnecting.
- **Smart sizing:** the desktop is scaled to the window on the GPU (bilinear when enlarging, trilinear when shrinking).
- **Multi-monitor fullscreen like mstsc:**
  - one fullscreen window per selected monitor;
  - the layout goes to the server, so Windows sees separate screens (`use multimon`, `selectedmonitors`);
  - or one stretched desktop (`span monitors`);
  - `/l` lists the monitor IDs.
- **Windowed multi-monitor:** one remote monitor at a time, switched with Ctrl+Alt+PgUp/PgDn.
- **Monitor hotplug:** plugging in, removing or changing a monitor updates the remote layout live.
- **App icon:** `sudo bash scripts/install-desktop.sh` installs rustytsc's icon and desktop entry (`--user` for your home folder only), so windows show a remote desktop icon instead of a generic one. On WSL, restart Linux afterwards (`wsl --shutdown`) for WSLg to pick it up; the entry then also shows in the Windows Start menu, and starts `rustytsc-session` from your PATH. Live on WSLg: the taskbar shows it (B10).
- **Statistics overlay (Ctrl+Alt+F12):** renderer, codec, decode path, queued frames, update and present rates, graphics bitrate (whatever the transport) and TCP bitrate, round-trip time, transport (TCP or TCP + UDP), audio (format, buffer, drift, underruns), desktop and window size.

### Rendering
- **GPU presentation** through EGL/GLES, with one context shared by every window. There is a CPU (shm) fallback.
- **Classic drawing at full speed:** with the graphics pipeline off and the connection speed on auto-detect, rustytsc reports a LAN to the server. A server that doesn't measure the link at sign-in otherwise assumes a slow one and sends a few updates a second, in bursts. A speed you choose is kept.
- **Graphics pipeline on the GPU** (MS-RDPEGFX):
  - surfaces, the cache, fills and copies are GPU textures and blits;
  - Planar, ClearCodec, RemoteFX and Progressive are decoded on the CPU;
  - H.264 AVC420, AVC444 and AVC444v2 are decoded by NVDEC (NVIDIA) or VA-API (Intel, AMD), with a software fallback, and converted to RGB in a shader.
- **Fullscreen video** takes about 12% of one CPU core (it took 47% with FreeRDP's own CPU pipeline). Typing, dragging windows and scrolling take 9 to 16%, and an idle session 0.2%. `scripts/profile-session.sh FILE.rdp` profiles a release session through these scenarios.
- **Memory:** FreeRDP's planar decoders are kept at the size of the pictures they get, not of the desktop (123 MB less for a session at 2560×1440, now about 410 MB). Hardware video decoding takes about 110 MB of that; the H.264 decoder setting (`--decoder=software`) trades it for CPU. The app frees a session's picture buffers and textures when it ends, in a window or a tab.
- **Frame pacing:** a frame is acknowledged to the server only once it is on screen, so the server sends no faster than we can show.

### Input
- **Keyboard input** follows the **remote** session's language and layout, as mstsc does. Lock keys are synchronized, and input methods fall back to Unicode.
- **Mouse:** all five buttons, plus high-resolution and horizontal wheels.
- **Server cursors**, including hidden cursors.
- **Classic text cursors** (Windows' I-beam made of inverted pixels) show as a solid black I-beam with a white edge, visible on any background, where FreeRDP draws a dotted line.
- **One design for every desktop:** WSLg's quirks are worked around only where they can't be the same everywhere (the app id it matches, RemoteApp cursor scaling and menus, the window shadow), recognised by its Wayland socket; the rest (dropping hidden popups, hiding the pointer with one transparent pixel, waiting for the screens to settle) is what every desktop gets.
- Built, but needs a bare-metal check (WSLg can't do these):
  - **Shortcut capture** (`keyboardhook`: Alt+Tab and the Windows key go to the remote session, in full screen and, with `keyboardhook:i:1`, in the app's tabs and windows);
  - **Relative mouse mode** (Ctrl+Alt+M) for games and 3D programs.

### Connection and security
- **Sign-in:** NLA/CredSSP with NTLM, and Kerberos when connecting by host name. TLS is always used.
- **Certificates:** checked with a trust store you answer once or always; `/public` saves nothing.
- **Untrusted `.rdp` files** ask before connecting, as mstsc does (a dialog from `rustytsc`; in the terminal when `rustytsc-session` runs alone):
  - a summary shows where the file connects and what it asks for;
  - its redirections stay off unless you allow them, by number in the prompt or with `--allow`;
  - nothing connects without a yes (a session run alone with no terminal to ask on doesn't connect);
  - after a yes it offers mstsc's "don't ask me again for connections to this computer": the next file for the same computer (and gateway) that asks for no more is connected with the same answer, without the question (kept in `~/.config/rustytsc/consent`; not with `/public`);
  - `--trust-file` applies a file you wrote yourself, and `--connect-untrusted` skips the question for scripts (the file stays restricted).
- **Signed `.rdp` files** (`rdpsign.exe`) are checked as mstsc checks them: the summary names the publisher when the signature holds and the certificate chains to an authority this machine trusts, and says so when it doesn't. A file changed after signing, or with a secure setting outside its signature, is refused (`--trust-file` overrides). Redirections still need `--allow`, as mstsc still asks.
- **Reliable UDP transport** (MS-RDPEUDP, through FreeRDP's client, still marked experimental there): when the server offers it, the graphics, audio and other dynamic channels move to a UDP tunnel next to the TCP connection, as with mstsc. Not through a gateway or proxy; lossy UDP isn't implemented. `--tcp-only` keeps everything on TCP. On a fast LAN it matches TCP; Wi-Fi isn't tested yet.
- **Auto-reconnect**, as mstsc: when the connection drops (a network break, or a broken UDP tunnel), the session tries again on its own, first at once, then every 3 s, up to 20 times (`autoreconnection enabled`, `autoreconnect max retries`). A notice over the desktop shows the attempt; closing the window stops it. Input typed while it is away isn't replayed.
- **Admin and credential modes:** `/admin`, `/restrictedAdmin` and `/remoteGuard`.
- **Passwords** are asked in the launcher's credentials dialog (or the terminal, when `rustytsc-session` runs alone), which names the computer or gateway they go to, and wiped from memory after use.
- **Saved credentials**, as mstsc's "Remember me": after you type them, it offers to keep them in the desktop keyring (GNOME Keyring, KWallet, KeePassXC: any Secret Service, through libsecret), one account per computer or gateway, saved only once the sign-in works. Next time it signs in with them without asking (a locked keyring asks for its own password first, as on WSL after Linux restarts); if they are rejected, it asks. `/prompt` asks anyway, `/public` never reads or saves them, and `--forget` removes them. Without a keyring it just doesn't offer.
- **Security audit (2026-12-02)** of all of our code, FreeRDP's UDP path and the Rust dependencies (`cargo audit`: no vulnerabilities): findings and what stays open are in [docs/archive/STATUS-REVIEWS.md](docs/archive/STATUS-REVIEWS.md#full-security-audit-2026-12-02).

### Redirection
- **Clipboard** in both directions: text, files (through FreeRDP's FUSE-backed helper: remote files appear in local file managers and copy on demand; local files are served to the server as it reads them), HTML (Windows' "HTML Format" ↔ `text/html`), RTF (↔ `text/rtf`) and images (PNG, and Windows bitmaps converted to and from PNG). The host's "Restrict clipboard transfer" policies decide which of these the server lets through.
- **Audio playback**, on by default as in mstsc, through our own player: a jitter buffer (150 ms by default, `--audio-latency`), clock-drift correction of at most ±0.5%, fades instead of clicks when the buffer runs dry, and the server's volume. It plays through PulseAudio (WSLg, or PipeWire's PulseAudio service). The output delay told to the server, which times video by it, is the median of the last 10 s, so short swings don't throw the picture out of step. The statistics overlay shows its format, buffer, drift and underruns.
  - **On WSL with systemd, turn off `systemd-timesyncd`** (`sudo systemctl disable --now systemd-timesyncd`). It fights WSL's own clock sync and leaves the clock running about 2% fast, so sound drifts up to 1.3 s behind the picture ([microsoft/WSL#42426](https://github.com/microsoft/WSL/issues/42426)).
- **Microphone** (`audiocapturemode:i:1`), through FreeRDP's audin channel and PulseAudio; the server picks the format (AAC on Windows 11).
- **Drives** (`drivestoredirect`), in Linux terms: `*` shares your home folder and removable media as they appear (never `/`), Windows drive letters are skipped, and a Linux folder (`/data` or `name(/data)`) is shared if it exists. The session prints what it shares.
- **Printers** (`redirectprinters`): every local CUPS printer shows on the remote, the default one marked. On WSL, `sudo apt-get install cups printer-driver-cups-pdf` gives a PDF printer that writes to `~/PDF`.
- **Cameras** (`camerastoredirect:s:*`): every V4L2 camera shows on the remote. FreeRDP can't pick single cameras, so a file that names or excludes some shares none, and says so. On WSL, a USB camera attached with [usbipd-win](https://github.com/dorssel/usbipd-win) works at small sizes (960×540); from about 720p up, USB/IP cuts frames short and the picture stays black.
- **USB devices** (`usbdevicestoredirect`): `*` shares the devices plugged in now and later, keeping keyboards, mice, sound, storage, hubs, smart cards and cameras local; a device can also be named by its Windows instance ID or `vid:pid`. An exclusion the client can't match shares nothing rather than too much. Your user needs write access to the device (a udev rule), and Windows blocks USB redirection by default: the host's policy "Do not allow supported Plug and Play device redirection" must be Disabled.
- **Location** (`--location=LAT,LON[,ALT]`): sends a fixed position to the remote over the location channel. Built, but not yet seen in a remote app: the test host's management keeps its location services off.

The redirections from an untrusted file stay off unless you allow them (`--allow=microphone,drives,printers,cameras,usb,location`, ...).

### RemoteApp

![A remote editor and its Open dialog, each in a window of its own, beside the connection manager](docs/images/remoteapp.png)

Tested live on WSLg with Notepad.
- `--app=PROGRAM` (or the file's `remoteapplicationprogram`) starts the program instead of the desktop. Each remote window, including ones the session didn't open, gets a Wayland window of its own; dialogs get theirs.
- Moving, resizing from edges and corners, maximizing, minimizing to the taskbar, restoring and closing work, and clicks and typing go to whichever window you pick.
- Menus and dropdowns show over their window, also past its edges, with a thin border in place of Windows' shadow.
- Remote windows have a thin blue outline and a small "user @ host" label, to tell them from local ones.
- Each window takes its icon from the remote program, where the compositor can show window icons (`xdg-toplevel-icon`, KDE Plasma 6.1 and later). WSLg can't, so there they show rustytsc's. The icons were checked arriving from the host; showing them needs a check on such a desktop.
- On a screen scaled to 200 %, the windows show sharp, at the size of local ones.
- The remote desktop covers all your screens, as with mstsc, unless `/w` and `/h` are given.
- Closing the last window logs the remote session off after 2 s, so nothing stays running on the server.
- Still to do: screen-sized layered popups, such as Windows 11's Snap Layouts bar, show black until they get transparency.

### The app (`rustytsc`)

![The connection manager: connections in groups, three sessions in tabs](docs/images/hero.png)

<p>
  <img src="docs/images/dialog.png" width="40%" alt="The connection dialog">
  <img src="docs/images/dialog-display.png" width="56%" alt="Show Options, on the Display page">
</p>

- **mstsc's dialog:** the computer (with the last ten, each with its user name) and user name, Connect, and Show Options for **every setting in the catalog**: mstsc's General, Display, Local Resources, Experience and Advanced pages, then RD Gateway, RemoteApp, Security, Network, Graphics and Diagnostics, listed down the side. A search box finds any setting by its name, help, `.rdp` key or switch, wherever it lives; the less common ones stay behind "Show advanced settings"; each row explains itself on hover, settings that another setting makes pointless are greyed out (the tooltip says which), and an undo button when it differs from the default. The window grows so the page list shows whole, within the screen (a page's settings scroll), and goes back to its compact size when they close. The compact dialog has a fixed size, as mstsc's does, and a size you give the window by hand stays when advanced settings are switched. Drives, USB devices and monitors have pickers: folders to share, drives connected later, the USB devices and monitors this computer has (listed by `rustytsc-session --list-devices`). The last settings stay in `~/.config/rustytsc/Default.rdp`.
- **Open, Save and Save As** `.rdp` files: the dialog edits the file in place, so everything it doesn't show is kept; editing a signed file drops its signature, as mstsc does.
- **One process per connection**, as mstsc: each `rustytsc-session` asks through the launcher, so its credentials ("Remember me" saves them in the keyring), certificate and consent questions are GTK dialogs, while the session itself has no GTK dependency. Its output goes to `~/.local/state/rustytsc/logs`. A failed connection shows mstsc's error dialog (with the log a click away) and brings the dialog back.
- **Opening `.rdp` files** from the file manager connects at once. A file rustytsc saved itself (its path and SHA-256 are kept) is applied as written; any other file goes through the consent dialog first, with mstsc's "Don't ask me again for connections to this computer".
- **The connections directory:** an encrypted file (`~/.local/share/rustytsc/connections.rtd`, AES-256-GCM) holding groups and connections, opened by a key in your desktop keyring, or by a password (Argon2id) where there is no keyring. Settings are inherited down the groups.
- **The connection manager** (Connections… in the dialog, beside Show Options; or `rustytsc --manager`) takes the dialog's place until you close it, and shows the directory as a tree with a search. Double-click to connect; drag entries between groups; right-click to edit, rename, duplicate, save as `.rdp` or delete. Edit opens the dialog on the entry: each setting says whether it is set there or inherited, and the undo arrow goes back to what the group gives. A saved password answers the session's question. The running sessions are listed with Disconnect. The dialog's ☰ › Save to Directory keeps its settings there.
- **Tabs:** in the manager, Connect opens the connection in a tab: the session draws into shared memory and the tab shows it, with keyboard, mouse, wheel, the remote cursor and the clipboard (through the app's, in tabs and in its windows: text, HTML, pictures and files both ways, as in a session's own window); resizing the window resizes the remote desktop. Buttons at the end of the tab bar act on the tab shown: Move to its own window, scaling (Resize the Remote Desktop, Smart Sizing, Smart Sizing with the aspect ratio kept), Full screen (the session's own; leaving it comes back to the tab), Previous and Next remote monitor, Send Ctrl+Alt+Del and Statistics (the connection bar's bars icon); each tab's own ✕ closes it and its session. Right-click › Connect in Own Window also moves the same session into a window, and its ☰ › Move to Tab brings it back. Closing the manager with tabs open asks first: Disconnect ends their sessions, Move to Windows keeps them going in windows of their own; if the app itself goes away, its sessions carry on in windows of their own.
- **Session windows:** a windowed connection started from rustytsc opens in a window of the same kind as the manager's: your desktop's title bar with minimize, maximize and close, and a ☰ menu with Move to Tab, Full Screen (Ctrl+Alt+Enter too), Statistics (Ctrl+Alt+F12 too), the same three scalings, Next and Previous Monitor (Ctrl+Alt+PgDn and PgUp too), Send Ctrl+Alt+Del and Disconnect. Full screen is as before (the session's own, with its connection bar), and leaving it comes back to that window. A windowed connection on several monitors shows one remote monitor at a time in that window (or in a tab, whose right-click menu has Next and Previous Monitor), the one shown taking the window's size, and its title says which. The statistics stay shown when you go to full screen and back. RemoteApp keeps the session's own windows.
- **Export and import:** ☰ › Export Directory… (or right-click › Export with a Password… for one group or connection, with what it inherits) writes an `.rtd` file encrypted with a password you choose, saved passwords included. ☰ › Import Files… merges it back at the top (right-click a group › Import Files Here… for that group), asking for that password, on this computer or another: groups of the same name join (if their settings differ, you see how and choose which to keep), and for entries already there you choose to replace them or keep both.
- **Preferences** (☰ › Preferences…, in the dialog and the manager; kept in `~/.config/rustytsc/app.toml`): what plain `rustytsc` opens (the dialog, or the manager); whether a connection opened from a file, `/v:` or `--connect` shows in its own window or a tab of the manager; minimizing the manager and the dialog to the notification area (a StatusNotifierItem: KDE, most panels, GNOME with the AppIndicator extension; greyed where there is none, as on WSLg), its icon bringing them back; and the directory's password, with locking after an idle time (☰ › Lock Directory in the manager at once). Locked, the directory forgets its contents until its password is typed, even where the keyring would open it; connections stay connected.
- **Share:** the bottom line of the dialog and the manager has buttons to share rustytsc on X, Bluesky, Reddit, Hacker News and Mastodon (which asks for your server once). They open the network's own page in your browser; nothing is posted without you.

### Files and testing
- **`.rdp` files:** reads and writes standard files (UTF-16 or UTF-8) and keeps settings it doesn't know.
- **Every setting in one catalog** (`rdpfile::catalog`): each `.rdp` key mstsc and FreeRDP read, with its default, page, label and switch, plus `rustytsc ...` keys for what `.rdp` files have no key for: proxy, TLS versions and security level, Kerberos, keyboard layout and type, GFX codecs, frames in flight, timeouts and keepalive, the gateway's transports, the client name, and the session's own options. A file from elsewhere can't set the ones that could weaken security or touch local files (a proxy, accepted certificates, protocols, Kerberos files, logs): they're dropped, as are its redirections unless you allow them. A test keeps the catalog complete against FreeRDP's own parser and checks each default against FreeRDP's.
- **mstsc-compatible command line** (see below).
- **Live test suite:** `bash tests/live/run.sh` runs 126 cases in 71 groups, one connection each and named after what they test ([docs/LIVE-TEST-GROUPS.md](docs/LIVE-TEST-GROUPS.md) lists them in run order). 45 of them test only our side and run against FreeRDP's Sample server on this machine, which the runner builds and starts itself (no host or account; it types the answers to the session's terminal questions). Cases that need you show in a panel inside the session window, with Done and verdict buttons; 47 are judged automatically from the log. It skips, with the reason, what the machine can't do, and commits the results without host or account details.

## Features: to do

### Needs a check on a Linux desktop (not WSL)
- Pixel-exact output on HiDPI and fractionally scaled screens.
- Shortcut capture and relative mouse mode (built, see above).
- RemoteApp windows showing the remote program's icon (built, see above).
- Zero-copy H.264: decoded frames stay on the GPU ([#2](https://github.com/HLalumiere/rustytsc/issues/2)).
- Location from the system's position (GeoClue; a fixed position works today).

### Planned
- **Audio:** a native PipeWire output (playback goes through PulseAudio today, which PipeWire desktops also serve), and a choice of audio formats by link speed.
- **Devices:** smart cards and serial ports.
- **The mouse cursor channel** (MS-RDPEMSC): our own client plugin, since FreeRDP has only the server side.
- **Touch and pen**, with pressure and tilt.
- **RD Gateway:** HTTP, WebSocket and RPC, with its own credentials. The `/g:` switch exists but isn't tested yet.
- **Sign-in:** Kerberos KDC proxy, smart card logon and Entra ID (AAD).
- **RemoteApp:** transparency for layered popups (see above).
- **The app:** relative mouse in a tab. Tabs and windows of the app get their picture through a GPU read-back; handing it over on the GPU instead (dmabuf) needs bare metal (WSLg's GPU driver takes no dmabuf). See docs/PLAN.md, "The app".
- **Releases:** the packages are built and installed by CI on every push (see Development), not yet attached to GitHub releases or published on Flathub.

### Not possible on Linux
- Placing RemoteApp windows at exact screen positions: Wayland compositors decide where windows go.
- Capturing system shortcuts on compositors without the shortcuts-inhibit protocol.
- Teams/AV redirection, which is proprietary.

## Installing

The [releases](https://github.com/HLalumiere/rustytsc/releases) (betas until 1.0) have packages for x86-64, built and checked by CI:

```sh
sudo apt install ./rustytsc_VERSION_amd64.deb          # Ubuntu 24.04
sudo dnf install ./rustytsc-VERSION-1.fc45.x86_64.rpm  # Fedora 45
flatpak install --user ./rustytsc-VERSION-x86_64.flatpak  # any desktop with Flatpak and Flathub
```

Then start **rustytsc Remote Desktop** from your desktop's menu, or `rustytsc` in a terminal (`flatpak run io.github.hlalumiere.rustytsc` for the Flatpak). The .deb is built for Ubuntu 24.04 and the .rpm for Fedora 45: other releases may lack the library versions they were built against. On Fedora, H.264 needs FFmpeg with its decoder (RPM Fusion's `ffmpeg-libs`); Fedora's own `ffmpeg-free` has none. The Flatpak hasn't been run on a desktop yet.

## Command line

`rustytsc [file.rdp] [/v:host] [/edit file.rdp] [switches]` is the app: no file opens the dialog, a file or `/v:` connects at once, `/edit` opens a file in the dialog, `--manager` opens the connection manager, and every other switch below goes to the session (give ours as `--name=value` there). The dialog follows the desktop's light or dark style (on WSL, Windows' app mode), or the one picked in its menu (Appearance), and links to this page at the bottom. One rustytsc runs per user: a later `rustytsc ...` hands its command line to the running one (a dialog for each file, the one already showing a file brought forward) and exits at once; `--new-instance` runs apart. `--version` prints the version. For testing, `--session-binary=PATH` runs that session program, and `--session-output=inherit` sends the sessions' output to the app's terminal instead of a log each (`~/.local/state/rustytsc/logs`).

The connections directory from the command line:
- `rustytsc --import=PATH` adds `.rdp` files, folders of them (subfolders become groups) or an exported `.rtd`; `--into=Group/Sub` picks a group that already exists (else the top); a folder becomes a group of its own name. The first import creates the directory. A file rustytsc didn't save asks in the terminal before its redirections are kept (without a terminal they are dropped); `--allow=clipboard,drives,…` keeps those without asking.
- `rustytsc --list` prints the groups and connections; `rustytsc --connect="Group/Name"` connects one.
- `rustytsc --directory-password` sets, changes or removes its password.

`rustytsc-session [file.rdp] [switches]`. Switches win over the file. There are two styles:
- **mstsc's switches** are written as mstsc takes them: `/name` or `/name:value`, any case. `-name` works too.
- **Switches mstsc doesn't have** are GNU long options: `--name`, `--name=value` or `--name value`, in lower case.

Anything else is the connection file, including an absolute path such as `/home/me/work.rdp`. Everything after `--` is a file name too. `--help` lists every switch.

### mstsc's switches
| Switch | What it does |
|---|---|
| `/v:host[:port]` | The remote computer, instead of (or overriding) the file's address |
| `/g:gateway` | Connect through this RD Gateway (not tested yet) |
| `/f` | Start fullscreen |
| `/w:width /h:height` | Window and desktop size, both together, 200 to 8192 |
| `/multimon` | Multi-monitor fullscreen: one remote monitor per local one (or `selectedmonitors` from the file) |
| `/span` | One remote desktop stretched over all the monitors |
| `/l` | List the local monitors with the IDs `selectedmonitors` uses, then exit |
| `/admin` | Connect to the console (admin) session |
| `/public` | Don't save trust or credentials, and don't use saved credentials (a public computer) |
| `/prompt` | Ask for credentials even when the file names a user or they are saved |
| `/restrictedAdmin` | Restricted Admin mode (your credentials aren't sent to the server) |
| `/remoteGuard` | Remote Credential Guard |
| `/?` | Show the usage |

mstsc's `/shadow`, `/control` and `/noConsentPrompt` aren't available. mstsc first asks the server over RPC for a shadowing invitation, and FreeRDP has no client for that. `/edit file.rdp` is the launcher's (`rustytsc`), as in mstsc; `/migrate` belongs to mstsc's old file format.

### The connection file
| Switch | What it does |
|---|---|
| `--trust-file` | Apply the file as written, redirections included (only for files you made) |
| `--allow=clipboard,drives,...` | Keep these redirections from an untrusted file: `clipboard`, `printers`, `drives`, `smartcards`, `webauthn`, `ports`, `pos`, `pnp`, `usb`, `cameras`, `microphone`, `location` |
| `--connect-untrusted` | Connect an untrusted file without asking first (scripts, the live test runner); its redirections stay off unless `--allow`ed |
| `--set=KEY:TYPE:VALUE` | Override one setting of the file, written as an `.rdp` line, for example `--set "audiomode:i:2"` or `--set "autoreconnection enabled:i:0"`. Repeatable. Works without a file too, and isn't restricted (you typed it) |
| `--location=LAT,LON[,ALT]` | Share this position with the remote (location redirection on): degrees, and metres above sea level, for example `--location=48.8584,2.2945,35`. A position from the system (GeoClue) isn't read yet |
| `--check` | Print what the file and switches would do (computer, gateway, publisher, what the file asks for and what is allowed), then exit without connecting |

### Sign-in
| Switch | What it does |
|---|---|
| `--user=NAME` | The account, instead of the file's. `DOMAIN\NAME` and `NAME@DOMAIN` work too |
| `--domain=DOMAIN` | The account's domain |
| `--forget` | Remove the credentials saved in the keyring for the computer (and its gateway, if any), then exit |
| `--cert-fingerprint=sha256:HEX` | Accept this server certificate without asking. Repeatable. With it, a certificate that would otherwise need a question is refused instead (certificates your system already trusts still pass). Colons in the hex are optional |

### Connection, sound and picture
| Switch | What it does |
|---|---|
| `--fullscreen` | Start fullscreen (as `/f`) |
| `--tcp-only` | Decline the server's reliable UDP tunnel and keep everything on TCP |
| `--audio-latency=MS` | Remote audio buffer target, 20 to 1000 ms (default 150): larger rides out a jittery network, smaller lowers the delay |
| `--audio-backend=native\|freerdp` | Play remote audio through our player (default) or FreeRDP's own PulseAudio backend (to compare) |
| `--renderer=gpu\|shm` | Draw with the GPU (default) or on the CPU (FreeRDP's own drawing) |
| `--decoder=auto\|cuda\|vaapi\|software` | The H.264 decoder (default `auto`: the first of NVDEC, VA-API and software that works) |

### Window
| Switch | What it does |
|---|---|
| `--title=TEXT` | The window title, instead of "host - Remote Desktop Connection" |
| `--app=PROGRAM`, `--app-args=TEXT` | Start this program as a RemoteApp (a path such as `notepad`, or `\|\|alias` for a published one) instead of the desktop (see "RemoteApp" above) |
| `--stats` | Open the statistics overlay (Ctrl+Alt+F12) as soon as the session connects |

### Diagnostics
| Switch | What it does |
|---|---|
| `--debug=TOPICS` | Log details, comma-separated, repeatable (or the `RUSTYTSC_DEBUG` variable, which also reaches sessions the manager starts). `clip`: the clipboard's format lists, paste requests and data sizes. `audio`: record the first 10 s of each audio stream to WAV files in the temporary directory, as sent and as played (`rustytsc-audio-<pid>-<n>-{in,out}.wav`), and log when playback starts, runs dry or overflows. `stats`: while the overlay is open, copy its figures to the log every 5 s (`scripts/compare-transport.sh` uses it), and from sign-in on write a `perf:` line every 5 s (server updates, pictures shown, how long input waits to be sent, and each stage of classic drawing, average and worst; in a tab, frames sent and their read-back time; `scripts/compare-tab.sh` uses it). `window`: window configures and the connection bar. `frames`: after a reconnect or a graphics reset, what the server draws in each of the next 40 frames (each operation with its colour) and when the held picture is released; with RemoteApp, every frame of the session. `rail`: every RemoteApp window order and channel message, the commands sent, and the pointer: entering and leaving each RemoteApp window, and motion over menus and other popups with the remote point it maps to. `cursor`: each pointer shape the server sends (its size, colour depth, and the shape drawn in characters) and shapes shown that weren't kept. `host`: in a tab or a window of the app, every message from the app but pointer motion, buffer returns and clipboard data |
| `--log-level=LEVEL` | FreeRDP's log level: `trace`, `debug`, `info`, `warn`, `error`, `fatal`, `off` (FreeRDP's `WLOG_LEVEL` still works too) |
| `--log-filter=FILTER` | FreeRDP's log filter, e.g. `com.freerdp.channels.drdynvc.client:DEBUG` (or `WLOG_FILTER`) |
| `--log-file=PATH` | Write our log and FreeRDP's to this file (appended, readable only by you) instead of the terminal. Questions still come up in the terminal |
| `--list-devices` | List the monitors and USB devices the dialog's pickers offer, then exit |
| `--version` | Print the version and the FreeRDP version, then exit |
| `--help` | Show the usage |

The app and the live test runner also use switches kept out of `--help`:
- `--prompt-fd=N`: the app's socket, which the session's questions go to.
- `--host-fd=N`: the app shows the session in a tab or a window of its own, over that socket (shared-memory pictures, input, cursor, clipboard); `--host-tab` says it starts in a tab.
- `--capabilities` prints what this machine offers (GPU, decoders, compositor protocols, monitors), one line each, then exits.
- `--credentials-fd=N`: the first sign-in reads the account and password from that pipe.
- `--test-fd=IN,OUT` are the test panel's pipes.
- `--test-drop=tcp:20` cuts the connection to the server 20 s after it is up (`udp:20`: the UDP tunnel), to test auto-reconnect. It's honoured only with `--test-fd`.

### Keyboard shortcuts
| Keys | What they do |
|---|---|
| Ctrl+Alt+Enter | Toggle fullscreen |
| Ctrl+Alt+F12 | Show or hide the statistics overlay |
| Ctrl+Alt+PgUp / PgDn | Windowed multi-monitor: show the previous or next remote monitor |
| Ctrl+Alt+M | Lock the pointer for relative mouse input, and release it |

They work in tabs and the app's windows too, except Ctrl+Alt+M. The app's windows and the tab bar also have buttons for full screen, statistics, monitors and Ctrl+Alt+Del.

## Development

Ubuntu 24.04 (WSL2 or bare metal):

```sh
git submodule update --init --depth 1   # vendor/FreeRDP, pinned to 3.33.1
bash scripts/setup-wsl.sh               # build deps + Rust
bash scripts/cargo.sh test --workspace  # cargo with the target dir on the Linux filesystem
bash scripts/cargo.sh run -p rustytsc   # the app from source (-- --manager for the manager)
bash scripts/freerdp-features.sh        # show which FreeRDP features/channels were built
bash scripts/test-server.sh             # end to end with no Windows host: FreeRDP's Sample server and a session in a tab's mode
bash tests/live/run.sh                  # live test suite against a real host (docs/LIVE-TESTS.md)
```
The first build compiles FreeRDP from `vendor/FreeRDP`, which takes several minutes. To
use the distribution's FreeRDP 3 instead (tested with Ubuntu 24.04's 3.32.2, from
`sudo apt install freerdp3-dev libwinpr3-dev`):

```sh
bash scripts/cargo.sh run -p rustytsc-session --features system -- myhost.rdp
bash scripts/cargo.sh test --workspace --features freerdp-sys/system
```

Distribution builds may leave out optional channels; Ubuntu's has no camera (rdpecam) or
WebAuthn (rdpewa) redirection.

### CI and packages

GitHub Actions ([.github/workflows/ci.yml](.github/workflows/ci.yml)) runs on every push
and pull request: the build, the unit tests and clippy; `cargo audit` (also weekly, for
advisories published since); and the packages, each kept as the run's artifact:

- **.deb** built on Ubuntu 24.04, then installed with apt in a clean Ubuntu 24.04 container
  and run.
- **.rpm** built and installed on Fedora.
- **Flatpak** (GNOME 49 runtime) built with flatpak-builder, as a bundle (not yet
  installed and run anywhere).

All three ship the vendored FreeRDP privately (`/usr/lib/rustytsc`, `/app/lib/rustytsc` in
the Flatpak), beside a distribution's own FreeRDP, never instead of it. To build them
yourself:

```sh
cargo install --locked --features cli cargo-about
bash scripts/notices.sh            # dist/THIRD-PARTY-NOTICES.md: every crate's license, and FreeRDP's
bash scripts/package.sh --deb      # dist/rustytsc_VERSION_ARCH.deb, on the Debian or Ubuntu release it is for
bash scripts/package.sh --rpm      # dist/rustytsc-VERSION-1.ARCH.rpm, on Fedora (rpm-build)
```

The Flatpak's manifest, [packaging/io.github.hlalumiere.rustytsc.yml](packaging/io.github.hlalumiere.rustytsc.yml),
says how to build it. A new version also needs its `<release>` line in
`data/io.github.hlalumiere.rustytsc.metainfo.xml` (`package.sh` checks).

## Dependencies and credits

This project stands on the work of many others. Thank you to everyone who built these.

### Protocol
- [FreeRDP](https://github.com/FreeRDP/FreeRDP) 3.33.1 (Apache-2.0), vendored in
  `vendor/FreeRDP`, including WinPR. It implements the RDP protocol, codecs and channels.

### Rust crates
| Crate | Used for | License |
|---|---|---|
| [smithay-client-toolkit](https://github.com/Smithay/client-toolkit) | Wayland windows, input, outputs, clipboard, event loop (calloop) | MIT |
| [wayland-client](https://github.com/Smithay/wayland-rs), [wayland-backend](https://github.com/Smithay/wayland-rs), [wayland-protocols](https://github.com/Smithay/wayland-rs), [wayland-egl](https://github.com/Smithay/wayland-rs) | Wayland protocol bindings, viewporter, fractional scale, EGL windows | MIT |
| [khronos-egl](https://github.com/timothee-haudebourg/khronos-egl) | EGL bindings (the session, and the app's tabs and windows) | MIT OR Apache-2.0 |
| [glow](https://github.com/grovesNL/glow) | OpenGL ES bindings (the session's drawing and read-back, the app's tabs and windows) | MIT OR Apache-2.0 OR Zlib |
| [bindgen](https://github.com/rust-lang/rust-bindgen) | Generating the FreeRDP and FFmpeg bindings | BSD-3-Clause |
| [cmake](https://github.com/rust-lang/cmake-rs), [pkg-config](https://github.com/rust-lang/pkg-config-rs) | Building and finding FreeRDP | MIT OR Apache-2.0 |
| [libc](https://github.com/rust-lang/libc) | System calls (poll, pipes, the app's sockets to each session, sealed shared memory for tabs and descriptor passing) | MIT OR Apache-2.0 |
| [libloading](https://github.com/nagisa/rust_libloading) | Loading libEGL and libsecret at run time | ISC |
| [sctk-adwaita](https://github.com/PolyMeilex/sctk-adwaita) | Window title bar and borders where the compositor draws none (GNOME, WSLg) | MIT |
| [cairo-rs](https://github.com/gtk-rs/gtk-rs-core), [pango](https://github.com/gtk-rs/gtk-rs-core), [pangocairo](https://github.com/gtk-rs/gtk-rs-core) | Drawing the connection bar and statistics overlay (text and shapes) | MIT |
| [gtk4](https://github.com/gtk-rs/gtk4-rs), [libadwaita](https://gitlab.gnome.org/World/Rust/libadwaita-rs), [gdk4-wayland](https://github.com/gtk-rs/gtk4-rs) | The app: the connection dialog, the manager, tabs and session windows, and the prompts | MIT |
| [async-channel](https://github.com/smol-rs/async-channel) | Session messages into the app's GTK main loop | MIT OR Apache-2.0 |
| [openssl](https://github.com/sfackler/rust-openssl) | Signed `.rdp` files; SHA-256 of the files the launcher saved; the connections directory's encryption (AES-256-GCM) | Apache-2.0 |
| [thiserror](https://github.com/dtolnay/thiserror) | Error types | MIT OR Apache-2.0 |
| [zeroize](https://github.com/RustCrypto/utils) | Wiping passwords from memory | MIT OR Apache-2.0 |
| [serde](https://serde.rs) and [serde_json](https://github.com/serde-rs/json) | The connections directory's contents; live test catalogue and results | MIT OR Apache-2.0 |
| [argon2](https://github.com/RustCrypto/password-hashes) | The connections directory's password (Argon2id) | MIT OR Apache-2.0 |
| [Simple Icons](https://simpleicons.org) | The X, Bluesky, Reddit, Hacker News and Mastodon logos on the share buttons (`crates/launcher/icons`) | CC0-1.0 |
| [toml](https://github.com/toml-rs/toml) | Live test catalogue; the app's preferences (`app.toml`) | MIT OR Apache-2.0 |
| [png](https://github.com/image-rs/image-png) | Clipboard images (PNG to and from Windows bitmaps) | MIT OR Apache-2.0 |

These crates pull in further crates of their own; `Cargo.lock` has the complete list.

### System libraries
Linked by FreeRDP or by this client, or installed by `scripts/setup-wsl.sh` for later
milestones:

- **Graphics and display:** Wayland, wayland-protocols, libxkbcommon, Mesa (EGL, GLES), libdrm,
  libva (VA-API)
- **Video and audio:** FFmpeg (libavcodec and libavutil, also used directly by `crates/media` for H.264 decoding; libswscale, libswresample), Opus,
  PulseAudio (libpulse-simple, also used directly by `crates/audio` for playback), PipeWire, ALSA
- **Security:** OpenSSL, MIT Kerberos, pcsc-lite (smart cards), libfido2 and libcbor
- **Devices:** libusb, CUPS, FUSE 3 (clipboard file copy), libv4l
- **Drawing:** Cairo and Pango (connection bar and statistics overlay)
- **Keyring:** libsecret (loaded at run time, for saved credentials)
- **UI:** GTK 4, libadwaita (the app: the dialog, the manager, tabs and session windows)
- **Other:** uriparser, cJSON, json-c, zlib
- **Testing:** sway and grim, for headless multi-monitor tests

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

FreeRDP (`vendor/FreeRDP`) is a separate project under the Apache License 2.0.
