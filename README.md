# rustytsc

A Wayland-native Remote Desktop (RDP) client for Linux, which connects to VNC servers
too. The name is a nod to Windows' `mstsc.exe`, with every feature that can work on
Linux. It is written in Rust on top of [FreeRDP 3](https://github.com/FreeRDP/FreeRDP),
with a VNC client of its own.

![rustytsc: Wayland-native Remote Desktop for Linux, made to match (and exceed!) mstsc](docs/images/banner.png)

A one-minute tour, from mstsc's dialog to the connection manager, sessions in tabs and RemoteApp:

https://github.com/user-attachments/assets/86a855bd-2f3c-41e3-b9fd-2f2bfb0ae464

<sub>The remote desktops in these pictures and this video are made up, drawn for them;
everything around them is rustytsc as it runs.</sub>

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
  - full screen on the monitors you pick (where the desktop doesn't say which one is
    primary or where they are, rustytsc asks you once);
  - RemoteApp programs in windows of their own;
  - `.rdp` files opened, edited and saved as they are.
- **VNC servers too:**
  - in the same dialog, manager, tabs and full screen, on one or several monitors;
  - encrypted where the server can (TLS, RealVNC's RSA-AES), and said plainly where it
    can't;
  - the picture as fast as the server has it where it can send unasked (TigerVNC), and
    never faster than the window shows it;
  - exact pictures while they arrive in time, lighter ones on a slow connection, and
    a picture that stands still made exact again, whatever it came as;
  - a connection that dies is noticed within seconds, and the session comes back by
    itself, as an RDP one does;
  - a virtual machine's sound from a QEMU or Proxmox display (written to QEMU's
    source and our own test server; not yet tried against a QEMU);
  - a QEMU machine's several screens, each on a port of its own, as one desktop with
    one pointer (checked against QEMU; not yet with a guest's desktop on two screens);
  - measured beside TigerVNC's viewer, remote-viewer and Remmina: less processor
    time for a film and for scrolling text, and on a slow link a picture that keeps
    moving ([the figures](https://github.com/HLalumiere/rustytsc/wiki/Graphics-and-Performance));
  - tested on every change against TigerVNC and x11vnc.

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

| | **rustytsc 1.0** | Remmina 1.4.44 | xfreerdp 3.35 | GNOME Connections 51 | KRDC 26.12 |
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

## A look around

<p>
  <img src="docs/images/window.png" width="49%" alt="A session in a window of its own">
  <img src="docs/images/fullscreen.png" width="49%" alt="Full screen, with the connection bar">
</p>
<p>
  <img src="docs/images/remoteapp.png" width="49%" alt="A remote editor and its Open dialog, each in a window of its own">
  <img src="docs/images/dialog-display.png" width="49%" alt="The connection dialog's options, on the Display page">
</p>

## Status

Version **1.6.1**, the latest release ([release notes](https://github.com/HLalumiere/rustytsc/releases/tag/v1.6.1)); the first, 1.0.0, came out 2026-12-21. Today you can:
- connect in a window, a tab or full screen, on one or several monitors, with GPU rendering and H.264 video;
- redirect sound, the microphone, the clipboard (text, HTML, RTF, images and files), drives, printers, cameras and USB devices;
- run remote programs in windows of their own (RemoteApp);
- keep your connections in the manager's encrypted directory;
- connect to VNC servers the same way ([VNC Connections](https://github.com/HLalumiere/rustytsc/wiki/VNC-Connections)).

New in 1.6.1: H.264 video is drawn straight from the video decoder's memory, by NVDEC and VA-API, for about 40 % less processor time in our measurements; a picture no longer stays frozen when the graphics card's decoder fails; on KDE Plasma, the primary monitor is the one Plasma says, and each RemoteApp window has its program's icon in the taskbar.

New in 1.6.0: tabs share their picture with the app on the GPU, for a fraction of the processor time (where the driver can); relative mouse (Ctrl+Alt+M) works in tabs, and lets go while the remote computer shows its pointer; with Location on, the remote computer gets where this one is from the desktop's location service; rustytsc knows which monitor is the primary one, or asks where the desktop doesn't say; on GNOME, RemoteApp windows can be maximized and tiled as local ones.

New in 1.5.1: newer versions of the libraries for encryption, drawing and error messages; nothing works differently.

New in 1.5.0: the fixes of a complete review of the code, over 230 of them. Saved passwords go to a VNC server that isn't encrypted, or doesn't show who it is, only once you accept that for the server; a redirected connection's sign-in names both computers; pictures paste to VNC servers that have the Extended Clipboard; and many smaller faults in tabs, RemoteApp, sound and the connections directory are gone. [SECURITY.md](SECURITY.md) says what is protected and how.

New in 1.4.0: "Sharper colour in H.264 video" (Codecs, with the advanced settings; off by default). Where H.264 carries one colour for every four pixels (RDP's AVC420, a VNC server's H.264), each pixel takes its colour from the neighbours that are as bright as it is, so coloured text keeps less of a fringe. Measured on a made picture; not yet looked at on Windows' own video.

New in 1.3.0: a VNC picture that stands still is made exact. What came as JPEG is asked for again once nothing moves, and shown as the remote computer has it; "Make a still picture exact" turns it off.

New in 1.2.0: VNC connections in the dialog and the manager, beside RDP. Choose "VNC" in the list left of "Computer" or type `vnc://host` in it; keep VNC connections in the directory; import a VNC viewer's `.vnc` files and Remmina profiles. They use the same windows, tabs and full screen as RDP: see [VNC Connections](https://github.com/HLalumiere/rustytsc/wiki/VNC-Connections).

Still to come: smart cards, the RD Gateway (built, not tested yet), enterprise sign-in and Flathub; more of VNC (its tests against macOS, RealVNC, TightVNC, UltraVNC, GNOME and QEMU servers are written and not run yet), then SPICE connections. It is tested on GNOME and KDE Plasma (Ubuntu 26.04, an NVIDIA GPU, four monitors) and, before that, on Windows' WSLg; an AMD GPU has decoded and drawn against our own test server only, and Intel's are still to be checked. The [Roadmap](https://github.com/HLalumiere/rustytsc/wiki/Roadmap) has the details.

## Installing

The [releases](https://github.com/HLalumiere/rustytsc/releases) have packages for x86-64. Versions follow [semantic versioning](https://semver.org): a fix raises the last number, a new feature the middle one.

```sh
sudo apt install ./rustytsc_VERSION_amd64.deb             # Ubuntu 24.04
sudo dnf install ./rustytsc-VERSION-1.fc45.x86_64.rpm     # Fedora 45
```

On any other desktop with Flatpak, install it from rustytsc's own Flatpak repository, which `flatpak update` then keeps up to date:

```sh
flatpak install --user https://hlalumiere.github.io/rustytsc/rustytsc.flatpakref
```

Then start **rustytsc Remote Desktop** from your desktop's menu. [Installing](https://github.com/HLalumiere/rustytsc/wiki/Installing) has the details, and how to build it from source.

## Getting started

- `rustytsc` opens mstsc's connection dialog: type the computer and your user name, then "Connect".
- `rustytsc --manager` opens the connection manager, to keep your connections in groups.
- `rustytsc work.rdp` connects with an `.rdp` file, as mstsc does.

[Getting Started](https://github.com/HLalumiere/rustytsc/wiki/Getting-Started) walks through the first connection.

## Documentation

The [wiki](https://github.com/HLalumiere/rustytsc/wiki) is the manual:
- **The app:** [Connection Dialog](https://github.com/HLalumiere/rustytsc/wiki/Connection-Dialog), [Connection Manager](https://github.com/HLalumiere/rustytsc/wiki/Connection-Manager), [Tabs and Windows](https://github.com/HLalumiere/rustytsc/wiki/Tabs-and-Windows), [Preferences](https://github.com/HLalumiere/rustytsc/wiki/Preferences).
- **Sessions:** [Display and Full Screen](https://github.com/HLalumiere/rustytsc/wiki/Display-and-Full-Screen), [Graphics and Performance](https://github.com/HLalumiere/rustytsc/wiki/Graphics-and-Performance), [Input and Keyboard](https://github.com/HLalumiere/rustytsc/wiki/Input-and-Keyboard), [Redirection](https://github.com/HLalumiere/rustytsc/wiki/Redirection), [RemoteApp](https://github.com/HLalumiere/rustytsc/wiki/RemoteApp).
- **Connections:** [Connection Options](https://github.com/HLalumiere/rustytsc/wiki/Connection-Options) (every setting, page by page), [Connection and Security](https://github.com/HLalumiere/rustytsc/wiki/Connection-and-Security), [RDP Files](https://github.com/HLalumiere/rustytsc/wiki/RDP-Files), [Command Line](https://github.com/HLalumiere/rustytsc/wiki/Command-Line).
- **Help:** [Troubleshooting](https://github.com/HLalumiere/rustytsc/wiki/Troubleshooting), [Roadmap](https://github.com/HLalumiere/rustytsc/wiki/Roadmap).
- **Project:** [Development](https://github.com/HLalumiere/rustytsc/wiki/Development), [Credits](https://github.com/HLalumiere/rustytsc/wiki/Credits).

The design and progress notes stay in the repository: [docs/PLAN.md](docs/PLAN.md), [docs/STATUS.md](docs/STATUS.md), [docs/LIVE-TESTS.md](docs/LIVE-TESTS.md) and, for VNC and SPICE, [docs/PROTOCOLS-PLAN.md](docs/PROTOCOLS-PLAN.md).

## Contributing

Bug reports from desktops we haven't tested are the most useful help right now. [CONTRIBUTING.md](CONTRIBUTING.md) says how to report, build and test; security problems go privately, as [SECURITY.md](SECURITY.md) says.

## Credits

rustytsc is built on [FreeRDP](https://github.com/FreeRDP/FreeRDP) 3.35.0, which implements the RDP protocol, its codecs and channels, and on GTK, libadwaita, FFmpeg and many Rust crates. [Credits](https://github.com/HLalumiere/rustytsc/wiki/Credits) lists them all. Thank you to everyone who built them.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

FreeRDP (`vendor/FreeRDP`) is a separate project under the Apache License 2.0.
