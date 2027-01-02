# rustytsc

A Wayland-native Remote Desktop (RDP) client for Linux, which connects to VNC servers and
virtual machines (SPICE) too. The name is a nod to Windows' `mstsc.exe`, with every feature
that can work on Linux. It is written in Rust on top of
[FreeRDP 3](https://github.com/FreeRDP/FreeRDP), with a VNC client of its own, and uses
[spice-gtk](https://gitlab.freedesktop.org/spice/spice-gtk)'s library for SPICE.

![rustytsc: Wayland-native Remote Desktop for Linux, made to match (and exceed!) mstsc](docs/images/banner.png)

A tour in under a minute and a half, from mstsc's dialog to the connection manager, RDP and
VNC sessions in tabs, and RemoteApp:

https://github.com/user-attachments/assets/4d4f66ac-11bb-48c7-98a3-3a7a8caaeb1e

<sub>The remote desktops in these pictures and this video are made up, drawn for them;
everything around them is rustytsc as it runs.</sub>

- **A connection manager for many servers:**
  - connections in groups and subgroups, with settings inherited down the groups;
  - a search, drag and drop, and sessions in tabs or windows of their own;
  - everything kept in one encrypted file (AES-256-GCM), unlocked by your desktop keyring
    or a password;
  - imported from folders of `.rdp` files, VNC viewers' `.vnc` files, virt-viewer's `.vv`
    files and Remmina profiles, and exported with a password.
- **Drawn on the GPU, without copies:**
  - the graphics pipeline runs in OpenGL ES;
  - H.264 video (and HEVC, where you turn it on and the server has it) is decoded by NVDEC or VA-API and drawn straight from the decoder's
    memory, with a software fallback;
  - a tab shares its picture with the app on the GPU, so it costs little more than a
    window (where the driver can; otherwise it is copied);
  - full screen at 2560×1440, video takes about 4 % of one CPU core and dragging a
    window about 8 % (Ryzen 7 9800X3D, NVIDIA GPU).
- **Sharp at any scale:**
  - the remote desktop is drawn 1:1 with your screen's pixels, at 200% or a fractional
    125%, so it is never blurred;
  - Windows gets each monitor's scale, so text is the same size as local text.
- **mstsc's features:**
  - full screen on the monitors you pick, with GNOME's or KDE Plasma's primary monitor
    (where the desktop doesn't say which one it is, rustytsc asks you once);
  - RemoteApp programs, Office among them, in Wayland windows of their own: several in one
    session with one sign-in, each drawn at the scale of the screen it is on, with its own
    icon on KDE Plasma, and maximized and tiled as local ones on GNOME;
  - sound, the microphone, the clipboard with files, drives, printers, cameras, USB
    devices and your location;
  - `.rdp` files opened, edited and saved as they are, and signed ones checked;
  - relative mouse (Ctrl+Alt+M) for programs that take the pointer, in tabs too.
- **A session that keeps going:**
  - UDP beside TCP where the server offers it, as mstsc does;
  - a dropped connection comes back by itself;
  - if the graphics card's decoder fails, the picture is back within seconds.
- **VNC servers too:**
  - in the same dialog, manager, tabs and full screen, on one or several monitors;
  - encrypted where the server can (TLS, RealVNC's RSA-AES), and said plainly where it
    can't;
  - exact pictures while they arrive in time, lighter ones on a slow connection, and
    a picture that stands still made exact again;
  - a virtual machine's sound from a QEMU or Proxmox display, and a QEMU machine's
    several screens as one desktop (both written, and tried only in part);
  - the consoles of Proxmox VE's virtual machines and containers, those without SPICE too:
    name the server and the machine, and sign in with your Proxmox account or an API token;
  - tested on every change against TigerVNC and x11vnc. The
    [VNC page](https://github.com/HLalumiere/rustytsc/wiki/VNC-Connections) has the rest.
- **Virtual machines, over SPICE** (QEMU, Proxmox VE, libvirt):
  - Proxmox's and virt-viewer's `.vv` files open with a double click;
  - sound, the microphone, USB devices and your folders, on one or several monitors;
  - with the machine's SPICE agent, its desktop takes the window's size, and text, pictures
    and files can be copied and pasted;
  - encrypted where the server can (TLS), and said plainly where it can't;
  - quick over a distance: see [Performance](#performance). The
    [SPICE page](https://github.com/HLalumiere/rustytsc/wiki/SPICE-Connections) has the rest.
- **An SSH tunnel for any of them:** name the computer to go through, as you would after
  `ssh`. Your keys and `~/.ssh/config` are used.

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

The other clients here all use FreeRDP for RDP, as rustytsc does: what differs is what
each one builds around it. This is as of December 2026, read from each project's source
(links below). Corrections are welcome.

✅ yes · 🟡 in part, or not by default · ❌ no

| | **rustytsc 1.12** | Remmina 1.4.44 | xfreerdp 3.35 | GNOME Connections 51 | KRDC 26.12 |
|---|---|---|---|---|---|
| **Draws on the GPU** | ✅ **OpenGL ES** | ❌ | ❌ <sup>1</sup> | ❌ | ❌ |
| **H.264 from the GPU's decoder to the screen without copies** | ✅ **NVDEC, VA-API** | ❌ | ❌ <sup>2</sup> | ❌ | ❌ |
| **RemoteApp, each program in its own Wayland window** | ✅ **several in one session** | ❌ | 🟡 X11 windows <sup>1</sup> | ❌ | ❌ |
| **Waits for a computer that restarts, then connects again** | ✅ **with a countdown** | ❌ | ❌ | ❌ | ❌ |
| **Sends the characters you type, whatever Windows' keyboard layout** | ✅ **dead keys and Compose too** | ❌ | 🟡 `/kbd:unicode`, dead keys don't combine | ❌ | ❌ |
| **Groups that hand their settings down** | ✅ **nested** | 🟡 groups, no inheritance | ❌ no manager | ❌ | 🟡 bookmark folders, no inheritance |
| **The whole connection list encrypted** | ✅ **one file** | 🟡 passwords only | ❌ no manager | 🟡 passwords only | 🟡 passwords only |
| **`.rdp` files** | ✅ **edited in place, unknown settings kept** | 🟡 import and export | 🟡 opens | ❌ | 🟡 opens, some settings |
| **Signed `.rdp` files checked** | ✅ | ❌ | ❌ | ❌ | ❌ |
| **UDP transport** | ✅ **on by default** | 🟡 a setting, off <sup>3</sup> | 🟡 build option <sup>3</sup> | ❌ | ❌ |
| **Cameras** | ✅ | ❌ | 🟡 build option, off | ❌ | ❌ |
| **Location, from the desktop's service** | ✅ | ❌ | ❌ | ❌ | ❌ |
| Runs natively on Wayland | ✅ GTK4 | ✅ GTK3 | ❌ through XWayland <sup>1</sup> | ✅ GTK3 | ✅ Qt 6 |
| Full screen on several monitors | ✅ those you pick, or spanned | ✅ | ✅ | ❌ | ✅ |
| H.264 video (AVC420, AVC444) | ✅ | ✅ but not in Ubuntu 26.04 <sup>4</sup> | ✅ | ✅ | ✅ |
| Sessions in tabs | ✅ | ✅ | ❌ | ❌ | ✅ |
| Tells Windows your screen's scale by itself | ✅ each monitor's | 🟡 set by hand | 🟡 set by hand | ❌ always 100 % | ✅ |
| Drives, microphone | ✅ | ✅ | ✅ | ❌ | ✅ |
| USB devices | ✅ | ✅ | ✅ | ❌ | ❌ |
| Reconnects an RDP session after a network break | ✅ | ✅ | ✅ with `+auto-reconnect` | ❌ | ❌ |
| RD Gateway | ✅ | ✅ | ✅ | ❌ | ✅ |
| Other protocols | VNC, SPICE | VNC, SPICE, SSH and more | none | VNC | VNC, SPICE |

<sup>1</sup> FreeRDP also has `sdl-freerdp`, a client on SDL3 that runs natively on Wayland and draws through SDL's renderer. Its RemoteApp support is new (3.32) and still marked experimental.<br>
<sup>2</sup> FreeRDP's library, which all of these clients use, can be built to decode H.264 on the GPU (`WITH_FFMPEG_HWACCEL`: experimental, off by default). The picture is then copied back to memory to be drawn.<br>
<sup>3</sup> Only with a FreeRDP built with its UDP support, which is experimental and off by default. rustytsc brings its own FreeRDP, built with it.<br>
<sup>4</sup> Ubuntu 26.04 builds the FreeRDP that Remmina uses without it: see [Performance](#performance).

Sources:
- Remmina:
  - [multi-monitor rewrite](https://gitlab.com/Remmina/Remmina/-/commit/af740ab5f3004aaa3164e4b61b02c34c11ec33cb);
  - [RemoteApp channel unused](https://gitlab.com/Remmina/Remmina/-/blob/v1.4.44/plugins/rdp/rdp_channels.c#L63);
  - [software drawing](https://gitlab.com/Remmina/Remmina/-/blob/v1.4.44/plugins/rdp/rdp_plugin.c#L1822);
  - [the UDP setting](https://gitlab.com/Remmina/Remmina/-/blob/v1.4.44/plugins/rdp/rdp_plugin.c#L2645);
  - [scale from its preferences](https://gitlab.com/Remmina/Remmina/-/blob/v1.4.44/plugins/rdp/rdp_settings.c#L798);
  - [when it reconnects](https://gitlab.com/Remmina/Remmina/-/blob/v1.4.44/plugins/rdp/rdp_plugin.c#L504).
- FreeRDP:
  - [ChangeLog](https://github.com/FreeRDP/FreeRDP/blob/3.35.1/ChangeLog);
  - [build options](https://github.com/FreeRDP/FreeRDP/blob/3.35.1/cmake/ConfigOptions.cmake#L146) (UDP, decoding on the GPU) and [the camera's](https://github.com/FreeRDP/FreeRDP/blob/3.35.1/channels/rdpecam/ChannelOptions.cmake);
  - [SDL RemoteApp](https://github.com/FreeRDP/FreeRDP/pull/13133);
  - [when it reconnects](https://github.com/FreeRDP/FreeRDP/blob/3.35.1/client/common/client.c#L1587) and [typing by the local layout](https://github.com/FreeRDP/FreeRDP/blob/3.35.1/client/X11/xf_keyboard.c#L1297).
- GNOME Connections:
  - [gtk-frdp session](https://gitlab.gnome.org/GNOME/gtk-frdp/-/blob/master/src/frdp-session.c) and [the scale it sends](https://gitlab.gnome.org/GNOME/gtk-frdp/-/blob/master/src/frdp-channel-display-control.c#L239);
  - [files it opens](https://gitlab.gnome.org/GNOME/connections/-/blob/51.0/src/application.vala#L157).
- KRDC:
  - [multi-monitor](https://bugs.kde.org/show_bug.cgi?id=503187);
  - [`.rdp` settings read](https://invent.kde.org/network/krdc/-/blob/v26.12.0/rdp/rdpviewfactory.cpp);
  - [gateway](https://invent.kde.org/network/krdc/-/commit/70d6bbfb);
  - [the session](https://invent.kde.org/network/krdc/-/blob/v26.12.0/rdp/rdpsession.cpp), scale included, with no reconnecting.

## Performance

**RDP,** beside other clients with the same Windows computer (1920×1080), the processor as a
share of one core. Each showed the film's 30 frames a second, or very nearly; rustytsc decodes
and draws them on the graphics card, the others on the processor:

| | **rustytsc** | Remmina, with H.264 <sup>1</sup> | Remmina, as Ubuntu has it <sup>1</sup> | xfreerdp <sup>2</sup> |
|---|---|---|---|---|
| Processor, a film over the whole desktop | **10.6 %** | 75 % | 231 % | 52 % |
| Processor, text scrolling by | **13.0 %** | 49 % | 28 % | 51 % |
| From a key to its picture during the film, half within | **37 ms** | 47 ms | 68 ms | 55 ms |
| The same on a quiet desktop | **6 ms** | – | 8 ms | 10 ms |
| Full screen video at 2560×1440 <sup>3</sup> | **4.1 %** | – | – | – |
| Dragging a window without stopping at 2560×1440, 60 frames a second <sup>3</sup> | **7.5 %** | – | – | – |
| 4K H.264, NVIDIA (NVDEC) <sup>4</sup> | **2.5 %** | – | – | – |
| 4K H.264, AMD (VA-API) <sup>4</sup> | **2.2 %** | – | – | – |
| A 2238×1313 tab repainted whole 60 times a second, app and session together <sup>3</sup> | **6 to 7 %** | – | – | – |

<sup>1</sup> Ubuntu 26.04 builds the FreeRDP that Remmina uses without H.264. Windows then sends films as RemoteFX Progressive, decoded on many threads: more than 100 % is more than one core, and it went from 116 to 248 % between runs. "With H.264" is the same Remmina with the same version of FreeRDP, built with it.<br>
<sup>2</sup> With the part of Xwayland, which it needs on a Wayland desktop: about 6 %.<br>
<sup>3</sup> Measured for rustytsc only, in an earlier round with other pictures, the first two with another Windows computer on the local network: not to be compared with the rows above.<br>
<sup>4</sup> A 3840×2160 desktop in a 1600×900 window, from our own test server: about 42 updates a second, each changing a small part.

**VNC,** beside other viewers on the same desktop, film and keys (1280×720), the processor
again as a share of one core:

| | **rustytsc** | TigerVNC's viewer | remote-viewer | Remmina |
|---|---|---|---|---|
| Processor, a film over the whole desktop | **3.1 %** | 12.8 % | 46 % | 8.6 % |
| The same through a gigabit link | **9.4 %** | 13.6 % | 46 % | 11.6 % |
| Processor, text scrolling by | **2.1 %** | 12.5 % | 22 % | 6.5 % |
| Film through 10 Mbit/s, frames a second | **19** | 7.8 | 1.3 | 0.8 |
| From a key to its picture meanwhile, half within | **122 ms** | 238 ms | 1342 ms | 1137 ms |

**SPICE,** beside other viewers with the same virtual machine (GNOME at 1920×1080), over
simulated connections: frames a second, and the time from a key to its picture, half within:

| | **rustytsc** | remote-viewer | Remmina |
|---|---|---|---|
| Full screen video, 50 Mbit/s, 20 ms | **27, 122 ms** | 5.6, 1022 ms | 5.9, 1026 ms |
| Full screen video, 1 Gbit/s, 1 ms | **26, 110 ms** | 24, 200 ms | 24, 200 ms |
| Full screen video, 10 Mbit/s, 30 ms | 7.7, **528 ms** | 7.8, 592 ms | 7.2, 566 ms |
| A 720p video beside scrolling text, 50 Mbit/s, 20 ms | **5.1, 344 ms** | 3.1, 1010 ms | 3.0, 1010 ms |
| The same with the helper (experimental) <sup>1</sup> | **28, 111 ms** | – | – |

<sup>1</sup> A small script that rustytsc can run on the computer of an SSH tunnel, off unless you turn it on: [what it does, and all of it](docs/SSH-HELPER.md).

Measured in December 2026 on a Ryzen 7 9800X3D with an NVIDIA RTX 4070 Ti:
- **RDP beside other clients:** rustytsc 1.12.0, Remmina 1.4.43 and xfreerdp 3.35.1, against
  Windows 11 24H2 in a virtual machine on the same computer, without a graphics card, with
  Windows' settings for H.264 in full colour (AVC444) and for 60 frames a second turned on; the
  middle of three runs, or of six for Ubuntu's Remmina.
  rustytsc and xfreerdp each had one small change, to get back into a session left open there:
  rustytsc's is in 1.12.1.
- **RDP, rustytsc alone:** 1.6.1; the 4K rows, the AMD one on the processor's own graphics, and
  the tab row on a desktop without a screen.
- **VNC:** 1.6.2, against TigerVNC's server on the same computer.
- **SPICE:** 1.11.0, against Proxmox VE 9.3's QEMU 11.1.3 with libspice-server 0.15.2, virtio
  graphics.

[Graphics and Performance](https://github.com/HLalumiere/rustytsc/wiki/Graphics-and-Performance)
has every VNC figure. The scripts to run them yourself are `scripts/compare-rdp.sh`,
`scripts/compare-vnc.sh`, `scripts/compare-spice.sh` and `scripts/profile-session.sh`.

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

Version **1.15.0** is the latest release ([release notes](https://github.com/HLalumiere/rustytsc/releases/tag/v1.15.0)); the first, 1.0.0, came out 2026-12-21.

What is new, by the version it came in:

### 1.16.2 (2027-01-02, not released yet)

- **Fixed:** HEVC video encoded by an NVIDIA card was decoded on the processor at many sizes, 3840×2160 among them. It stays on the graphics card now. The statistics name HEVC, where they said H.264.

### 1.16.1 (2027-01-02, not released yet)

- **HEVC is agreed on in a way of rustytsc's own.** Turned on, it no longer offers a remote computer the versions of the graphics pipeline that Microsoft doesn't document, which were never tried with Windows: only a server that knows rustytsc's own way sends HEVC, and none is out yet. Others send H.264 as always.

### 1.16.0 (2027-01-02, not released yet)

- **A paste of files goes on when you copy something else meanwhile**, on either computer, as with Windows' own client. The remote computer has to offer the clipboard's locks for that; it hasn't been tried with Windows yet.
- **Fixed:** the clipboard stopped working with a server that ends it over locks it wasn't told of, as FreeRDP's own does.
- **Settings that do nothing here say so** in the dialog: persistent bitmap caching, the gateway's logon method, the two for camera video, and Plug and Play devices.

### 1.15.0 (2027-01-01)

- **The consoles of Proxmox VE's virtual machines and containers, over VNC**, those without SPICE too: choose VNC, give the Proxmox server as the computer, and the machine's number or name under "Proxmox machine". Sign in with your Proxmox account, its second factor included, or with an API token. Tried with Proxmox VE 9.3.1, on one server.
- **HEVC video (H.265)**, off until you turn it on ("HEVC (H.265)" under Graphics, with the advanced settings shown): a clearer picture at the same bandwidth, with full colour, from a remote computer that sends it, where your graphics card decodes it. Hardly any does yet, and it hasn't been tried with Windows.
- **Fixed:** a VNC server's H.264 video whose pictures are cut off on the left could be read past its end.

### 1.14.2 (2026-12-31)

- **Alt+F and other Alt+letter keys reach the remote computer from a tab.** With no connections saved, the app's own buttons took some of them.

### 1.14.1 (2026-12-31)

- **A connection through an RD Gateway no longer stalls now and then** at the sign-in, to end after some seconds in "Timeout waiting for activation". It came with FreeRDP 3.35.0, in rustytsc 1.5.1.

### 1.14.0 (2026-12-31)

- **Kerberos goes through the SSH tunnel** with the RDP connection that uses one: a company's sign-in works from outside its network, and nothing of it is looked up on yours. rustytsc finds the Kerberos server from the SSH computer. Tried with MIT's Kerberos, not yet with a Windows domain.

### 1.13.0 (2026-12-31)

- **RDP through an SSH tunnel**, as VNC and SPICE connections could already: name the computer with SSH, and the connection goes through it, an RD Gateway's too. Certificates and passwords still go by the remote computer's own name, and so does Kerberos, which asks its own server directly and not through the tunnel. Remmina's RDP profiles bring their tunnel along. Not yet tried with Windows.
- **`rdp://` addresses and links**, Microsoft's with settings in them too. A link asks before it connects, as a file from someone else does.
- **`/v:host` takes its protocol from the port** (5900 to 5999 VNC, 5930 SPICE), else it is RDP, and no longer what the dialog last connected with.

### 1.12.1 (2026-12-30)

- **Back into a session left open**: some Windows computers ended the connection instead of showing the session you had left. rustytsc now signs in there directly.
- **Windows at the size you chose**, also when a small monitor is listed before the large ones.

### 1.12.0 (2026-12-30)

- **A restarting computer is waited for**: rustytsc says so, with a countdown and Cancel, and connects again once it is back.
- **Signing in where the domain can't be reached**: a computer whose VPN isn't up yet refused the right password. rustytsc now asks whether to use the computer's own sign-in, and says what that means for your password.
- **Type with your own keyboard layout**: "Type text with the local layout" sends the characters you type, dead keys and Compose included, whatever layout Windows has. The work of [@Scarpy19](https://github.com/Scarpy19), as are the next three.
- **What to reopen as RemoteApp** when a reconnect leads to a new session: the same launches again, only the programs, or nothing.
- **Plain RemoteApp windows**, without the outline and the account's name, if you ask for them.
- **RemoteApp and the full desktop**: opening the desktop just after closing a program's last window no longer makes Windows ask about a session nobody uses, and AltGr+Tab no longer opens Windows' own window switcher.

### 1.11.0 (2026-12-30)

- **SPICE**: the screens of virtual machines on QEMU, Proxmox VE and libvirt, with sound, the microphone, USB devices, shared folders, several monitors and the clipboard. Tried with Linux machines (GNOME, Plasma), Windows 11 and Proxmox VE 9.3, all on one computer; not yet with a server far away.
- **SSH tunnel** for VNC and SPICE connections, with your own keys and `~/.ssh/config`. For SPICE, an experimental [helper](docs/SSH-HELPER.md) makes text that scrolls several times quicker over a distance.

### 1.10.2 (2026-12-29)

- **High-resolution mouse wheels** scroll by as much of a notch as the desktop says they turned.

### 1.10.1 (2026-12-29)

- **Word's Find and Replace** (RemoteApp): clicks on the document no longer land in the dialog, and it keeps its size on a screen at 125 %. The first is [@Scarpy19](https://github.com/Scarpy19)'s work.
- **Reconnecting after a sign-out**: if Windows signed you out just as the connection broke, rustytsc now signs in anew instead of being refused until it gives up.

### 1.10.0 (2026-12-29)

- **Several RemoteApp programs in one session**: the second program opens in the session that is open, without signing in again. If the settings differ, rustytsc asks before it makes a second connection, and "Never share a RemoteApp session" keeps a program apart. Tried on Windows with Notepad and Paint, not yet with Office.
- **`rustytsc --wait`** stays until the program or connection it started is over, for scripts and tools such as WinApps.

<details>
<summary>1.9.0 to 1.6.1</summary>

### 1.9.0 (2026-12-28)

- **RemoteApp windows at each screen's own scale**: moved between screens with different scales, a window is drawn anew for the one it is on, sharp and at the same size.

### 1.8.6 (2026-12-28)

- **Office as RemoteApp**: Word, Excel and other programs behave much more like local ones. Dialogs have windows of their own that stay on top and keep the clicks and the typing, menus stay whole on your screen, and a click lands on the window you clicked. Much of it was found and fixed by [@Scarpy19](https://github.com/Scarpy19).

### 1.8.3 (2026-12-28)

- **Passwords in the Flatpak**: the password a running session keeps for reconnecting is no longer written to disk.

### 1.8.0 (2026-12-27)

- **An AppImage**: one file for most distributions, nothing to install. And a recipe for Arch Linux (1.8.1).

### 1.7.0 (2026-12-27)

- **Updates with your system**: apt and dnf repositories, and packages for Ubuntu 26.04 and Debian 13 too.
- **Save an open connection** to the directory, from its tab or its window.

### 1.6.4 (2026-12-27)

- **Your monitor's scale**: the remote computer draws at it, so its text is as large as your own, and tabs are sharp at 125 %.
- **Full screen from the manager**: a connection set to full screen opens so, not in a tab.

### 1.6.3 (2026-12-26)

- **A full review of the code**: 58 findings, all fixed. Among them: a file from someone else no longer gets your saved gateway password without asking, and changes to your connections are no longer lost when they can't be saved. [The findings](docs/archive/REVIEW-2026-12-26.md) are listed.

### 1.6.2 (2026-12-26)

- **Lighter VNC**: a film takes a fifth of the processor time it took, where the network has room.

### 1.6.1 (2026-12-26)

- **Video without copies**: H.264 is drawn straight from the video decoder's memory (NVDEC or VA-API), for about 40 % less processor time in our measurements.
- **Tabs without copies**: a tab's picture is shared with the app on the GPU, where the driver can.
- **Relative mouse in tabs**, which lets go while the remote computer shows its pointer.
- **Location** from the desktop's own location service.
- **The primary monitor** is asked of GNOME and KDE Plasma, or of you where the desktop doesn't say.
- **RemoteApp**: maximizing and tiling on GNOME, each program's icon in KDE Plasma's taskbar.
- **No more frozen picture** when the graphics card's decoder fails.

</details>

What came before is in the [releases](https://github.com/HLalumiere/rustytsc/releases). [SECURITY.md](SECURITY.md) says what is protected and how.

Still to come: smart cards, the RD Gateway (built, tried only against a stand-in for one) and enterprise sign-in; more of VNC (its tests against macOS, RealVNC, TightVNC, UltraVNC, GNOME and QEMU servers are written and not run yet), and SPICE with 3D machines and smart cards. It is tested on GNOME and KDE Plasma (Ubuntu 26.04, an NVIDIA GPU, four monitors) and, before that, on Windows' WSLg; an AMD GPU has decoded and drawn against our own test server only, and Intel's are still to be checked. The [Roadmap](https://github.com/HLalumiere/rustytsc/wiki/Roadmap) has the details.

## Installing

rustytsc has [repositories of its own](https://hlalumiere.github.io/rustytsc/), signed, for x86-64. Add yours once, and rustytsc is updated with the rest of your system. If you installed a downloaded package before, add the repository the same way: the next update takes it from there.

**Ubuntu 24.04 and 26.04, Debian 13:** add the apt repository, then install.

```sh
# Add the repository for your release (its key is in the file)
sudo wget -O /etc/apt/sources.list.d/rustytsc.sources "https://hlalumiere.github.io/rustytsc/apt/$(. /etc/os-release; echo $VERSION_CODENAME).sources"
sudo apt update
# Install; later, "sudo apt upgrade" updates it
sudo apt install rustytsc
```

After an upgrade to another release of Ubuntu or Debian, run these again.

**Fedora 45:** add the dnf repository, then install.

```sh
# Add the repository (dnf asks whether to take its key)
sudo dnf config-manager addrepo --from-repofile=https://hlalumiere.github.io/rustytsc/rpm/rustytsc.repo
# Install; later, "sudo dnf upgrade" updates it
sudo dnf install rustytsc
```

**Any other desktop, with Flatpak:** this adds the Flatpak repository and installs from it; later, `flatpak update` updates it.

```sh
flatpak install --user https://hlalumiere.github.io/rustytsc/rustytsc.flatpakref
```

**Without installing (from 1.8.0):** the AppImage is one file for x86-64 systems with glibc 2.39 or newer (Ubuntu 24.04, Debian 13, Fedora 40, Arch, openSUSE Tumbleweed). Download `rustytsc-VERSION-x86_64.AppImage` from the [releases](https://github.com/HLalumiere/rustytsc/releases), then:

```sh
chmod +x rustytsc-*-x86_64.AppImage
./rustytsc-*-x86_64.AppImage
```

**It uses your system's FFmpeg for H.264 video**, and has none of its own: `sudo apt install ffmpeg` on Ubuntu and Debian, `ffmpeg-libs` from [RPM Fusion](https://rpmfusion.org/Configuration) on Fedora, `ffmpeg` from [Packman](https://en.opensuse.org/Additional_package_repositories#Packman) on openSUSE, `sudo pacman -S ffmpeg` on Arch (FFmpeg 6 to 9). Everything else works without it, but remote computers then send their picture in other ways, which can take more bandwidth.

"Add to the Applications Menu", in its own menu, gives it an entry, its icon and its file types; keep the file where it is after that, or start it once from its new place. It needs `fusermount3` (the package `fuse3`), which most desktops have; without it, unpack the file once with `--appimage-extract` and start `squashfs-root/AppRun`. It doesn't update itself: download the next release, or use a tool such as AppImageUpdate. The libraries inside get their fixes only with a new rustytsc, so prefer a package above if there is one for your system.

**Arch Linux:** a recipe that builds and installs it with pacman comes with each release (`rustytsc-VERSION-arch-recipe.tar.gz`; the release's notes have the steps). It isn't in the AUR yet, which takes no new accounts at the moment. It doesn't update itself.

The [releases](https://github.com/HLalumiere/rustytsc/releases) have the same packages as files. Versions follow [semantic versioning](https://semver.org): a fix raises the last number, a new feature the middle one.

Then start **rustytsc Remote Desktop** from your desktop's menu. [Installing](https://github.com/HLalumiere/rustytsc/wiki/Installing) has the details, and how to build it from source.

## Getting started

- `rustytsc` opens mstsc's connection dialog: type the computer and your user name, then "Connect".
- `rustytsc --manager` opens the connection manager, to keep your connections in groups.
- `rustytsc work.rdp` connects with an `.rdp` file, as mstsc does.
- `rustytsc work.rdp "--app=||excel"` opens one remote program in windows of its own ([RemoteApp](https://github.com/HLalumiere/rustytsc/wiki/RemoteApp)).

[Getting Started](https://github.com/HLalumiere/rustytsc/wiki/Getting-Started) walks through the first connection.

### Keyboard layout per RDP connection

In **Local Resources → Keyboard**, the same settings apply to a desktop and to RemoteApp:

- **Windows keyboard layout** defaults to `0`: the remote account keeps its layout. To request another, enter its Windows layout ID in decimal, for example `1034` for Spanish (`rustytsc keyboard layout:i:1034` in the `.rdp` file).
- **Type text with the local layout** (`rustytsc local text:i:1`) sends printable characters as Unicode. Shortcuts, navigation and the space bar still use key positions, so you can also choose a Windows layout for them. The advanced **Unicode input** setting must be on (the default).

Local text takes the symbols of the local layout, in windows and tabs, and combines dead keys and the Compose key here, with the locale's compose table. It doesn't connect to a local input method. For a remote input method, dead keys composed by Windows or programs that read physical keys, leave local text off.

## Documentation

The [wiki](https://github.com/HLalumiere/rustytsc/wiki) is the manual:
- **The app:** [Connection Dialog](https://github.com/HLalumiere/rustytsc/wiki/Connection-Dialog), [Connection Manager](https://github.com/HLalumiere/rustytsc/wiki/Connection-Manager), [Tabs and Windows](https://github.com/HLalumiere/rustytsc/wiki/Tabs-and-Windows), [Preferences](https://github.com/HLalumiere/rustytsc/wiki/Preferences).
- **Sessions:** [Display and Full Screen](https://github.com/HLalumiere/rustytsc/wiki/Display-and-Full-Screen), [Graphics and Performance](https://github.com/HLalumiere/rustytsc/wiki/Graphics-and-Performance), [Input and Keyboard](https://github.com/HLalumiere/rustytsc/wiki/Input-and-Keyboard), [Redirection](https://github.com/HLalumiere/rustytsc/wiki/Redirection), [RemoteApp](https://github.com/HLalumiere/rustytsc/wiki/RemoteApp).
- **Connections:** [Connection Options](https://github.com/HLalumiere/rustytsc/wiki/Connection-Options) (every setting, page by page), [Connection and Security](https://github.com/HLalumiere/rustytsc/wiki/Connection-and-Security), [RDP Files](https://github.com/HLalumiere/rustytsc/wiki/RDP-Files), [VNC Connections](https://github.com/HLalumiere/rustytsc/wiki/VNC-Connections), [SPICE Connections](https://github.com/HLalumiere/rustytsc/wiki/SPICE-Connections), [Command Line](https://github.com/HLalumiere/rustytsc/wiki/Command-Line).
- **Help:** [Troubleshooting](https://github.com/HLalumiere/rustytsc/wiki/Troubleshooting), [Roadmap](https://github.com/HLalumiere/rustytsc/wiki/Roadmap).
- **Project:** [Development](https://github.com/HLalumiere/rustytsc/wiki/Development), [Credits](https://github.com/HLalumiere/rustytsc/wiki/Credits).

The design and progress notes stay in the repository: [docs/PLAN.md](docs/PLAN.md), [docs/STATUS.md](docs/STATUS.md), [docs/LIVE-TESTS.md](docs/LIVE-TESTS.md) and, for VNC and SPICE, [docs/PROTOCOLS-PLAN.md](docs/PROTOCOLS-PLAN.md).

## Contributing

Bug reports from desktops we haven't tested are the most useful help right now. [CONTRIBUTING.md](CONTRIBUTING.md) says how to report, build and test; security problems go privately, as [SECURITY.md](SECURITY.md) says.

## Credits

rustytsc is built on [FreeRDP](https://github.com/FreeRDP/FreeRDP) 3.35.1, which implements the RDP protocol, its codecs and channels, and on GTK, libadwaita, FFmpeg and many Rust crates. [Credits](https://github.com/HLalumiere/rustytsc/wiki/Credits) lists them all. Thank you to everyone who built them.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

FreeRDP (`vendor/FreeRDP`) is a separate project under the Apache License 2.0.
