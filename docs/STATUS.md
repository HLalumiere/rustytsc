# Status (2027-01-02)
- Plan: [PLAN.md](PLAN.md); VNC and SPICE: [PROTOCOLS-PLAN.md](PROTOCOLS-PLAN.md). Live tests: [LIVE-TESTS.md](LIVE-TESTS.md), results in [live-results](live-results).
- Finished work, as it was recorded, is in [archive](archive): [M0 to M3 and the live test suite](archive/STATUS-M0-M3.md), [M4 and M5](archive/STATUS-M4-M5.md) (redirection, RemoteApp, sign-in, UDP, auto-reconnect, the command line), [the app, P1 to P4](archive/STATUS-APP-P1-P4.md), [P5 and P6](archive/STATUS-APP-P5-P6.md) (tabs, windows of the app, the test server), [reviews and audits](archive/STATUS-REVIEWS.md); by version, [0.82.0 to 1.5.1](archive/STATUS-0.82-1.5.md) and [1.6.0 to 1.14.2](archive/STATUS-1.6-1.14.md). Finished plans are there too ([packages](archive/PACKAGES-PLAN.md), RemoteApp's [scales](archive/REMOTEAPP-SCALE-PLAN.md) and [sharing](archive/REMOTEAPP-SHARING-PLAN.md), the [smoke tests](archive/SMOKE-PLAN.md)), and the three full code reviews ([2026-12-19](archive/REVIEW-2026-12-19.md), [20](archive/REVIEW-2026-12-20.md), [26](archive/REVIEW-2026-12-26.md)).

## Where it stands
The latest release is 1.15.0 (2027-01-01), the twenty-fifth: the consoles of Proxmox VE's machines over VNC, and HEVC (both below). Main is at 1.16.2, not released: pastes of files that go on, fewer dependencies, the checks run here, and HEVC agreed on in our own way (below). What each earlier release brought is in the README's "What's new", and how, in the [archive](archive/STATUS-1.6-1.14.md).

M0 to M3 are done. Of M4, sound, the microphone, the clipboard, drives, printers, cameras, USB devices and location are done; of M5, RemoteApp, signed files, saved credentials, auto-reconnect and UDP. The app is done (P1 to P7), and so are VNC and SPICE. Versions are semantic: PLAN.md, "Versions".

## The docs in step with the code (2027-01-02, 1.16.0)
- **Every page of the wiki and the documents here** were read against the code; what was outdated or wrong is corrected, and finished work moved to the [archive](archive).
- **Found on the way:** five settings that do nothing were shown as if they did. The dialog says "no effect here" now, with why: persistent bitmap caching, the gateway's logon method, "Encode camera video", "Camera video quality", and Plug and Play devices. Two RemoteApp programs that differ in those alone share a session. Some tooltips said what isn't so (`rdpfile/src/tips.rs`).

## Fewer dependencies (2027-01-02, 1.16.0)
- **Dropped:** `async-channel` and the five crates it brought (`futures-channel`, which GTK's crates use already, does the same), and the four that drew the title bar's text, one unmaintained and one withdrawn; `skrifa` does that, with three more crates. 188 are compiled instead of 194.
- **Looked at, and they stay:**
  - `argon2`: OpenSSL has Argon2 from 3.2, and Ubuntu 24.04 has 3.0.
  - `quick-xml` twice: ours is 0.43, and `wayland-scanner` wants 0.41, only while building.
  - `xkbcommon` stays at 0.8 as long as `smithay-client-toolkit` does: 0.9 would be a second one.
  - `miniz_oxide` twice, and `flate2`'s two zlibs: `png` brings them, and has no setting for it. `rfb` needs `zlib-rs` for its speed.
  - `zune-jpeg` and `png` beside FFmpeg and cairo: they read what a server sends, in safe Rust.
  - `wayland-backend` is named nowhere in our code, but what `wayland-scanner` generates uses it.

## The clipboard's locks (2027-01-01, 1.16.0)
- **What it is:** a paste of files that is under way goes on when something else is copied, either way, as with Windows' own client. Before, a remote file being read here ended with an error at the next copy, on either side; a local one being read by the server, once the server asked for the list of other files.
- **How RDP does it:** each side can lock what the other's clipboard holds (MS-RDPECLIP, `CB_CAN_LOCK_CLIPDATA`); requests for files then name the lock. The session announces it only to a server that has it.
- **With a server without locks** nothing changes: the next copy ends the reading of a remote file, and the server reads a local one on whatever is offered here, until it asks for the list of other files. (The first version of this branch ended that at the next offer, even at the same one again as the focus came back: found in its review.)
- **Why FreeRDP leaves it out** (commented out in `cliprdr_file_context_current_flags`, 3.35.1 and its master): its file helper forgets every file it shows at the next format list, either side's ("TODO: assign timeouts to old locks instead"; the commit that wrote it, d7d3055b5, calls the timeouts "a bit hard"). And by its code it finds our files by the server's lock in the plain case only: not when the same files are copied twice, and not when the server asks without a lock.
- **It sent locks all the same,** for each list of a server that has them, without having announced that it can. FreeRDP's own server ends the clipboard's channel over that (`cliprdr_server_receive_lock_clipdata`), so 1.15.0 has no clipboard with such a server that offers locks, as our test server with `--clip-locks` shows. The session's locks are its own now, and it sends none it hasn't announced.
- **Now** (`freerdp/src/clipheld.rs`, `cliphelper.rs`, `clipfiles.rs`): the session keeps the locks itself. FreeRDP is unchanged: each copy that is held has a helper of its own, with a FUSE mount of its own, on a channel made up for it. Where no more mounts can be made, and with a FreeRDP of the system's before 3.34 (all helpers of a process take the same folder there, so there is one), files pasted while a held copy has the mount are copied here first, as without FUSE.
- **When a remote copy goes:** at once if it was never pasted. If it was, once something else was copied and nothing was read of it for five minutes: nobody tells when a file manager is done, and it may be asking whether to replace a file. Four are held at the most, beside the one the clipboard has.
- **When a local one goes:** when the server gives its lock back, or once something else was copied here and the server read nothing of it for ten minutes, lock or not.
- **Without FUSE** (the Flatpak): the copying goes on for a paste that still waits, one beside the newest at the most, and its lock goes back when it is done. File managers begin such a copy by only looking at the clipboard, so now and then one is finished for nobody. The folders of the last five pastes stay, each for five minutes after the next. In the app's tab each paste has a number (host protocol 15), as a later one may be answered first.
- **Checks:** unit tests, some with FreeRDP's helper on a made-up channel (`clipfiles_tests.rs`). `clip-smoke.sh` F7, with our test server's new `--clip-locks`: through FUSE, without it, in the app's tab, and the server reading ours; and with the same server without locks, where the same reading of a remote file ends with an error, which shows that it is the locks that keep it. (1.15.0 fails F7 for another reason, the lock it sends unannounced.) By hand with another server that has the locks, in GNOME and in Plasma: 40 MB each way, read slowly, with text, another file and the other end's text copied meanwhile. That server takes an unannounced lock: 1.15.0 keeps its clipboard there, and what it reads ends at the next copy.
- **Not tried:** Windows (live case F1 asks for it now), the installed Flatpak, a system's FreeRDP before 3.34.

## Checks run on the maintainer's computer (2027-01-02)
- **GitHub only does CodeQL for main and the packages and releases** (the user: as little as can be there). Nothing runs for branches and pull requests any more, and no schedule is left: `scripts/check.sh` runs the unit tests, clippy, every smoke test but SPICE's and the Flatpak's (as many at once as GitHub had jobs for them, seven: 483 s, and 890 s with four), `cargo audit` and the look for a newer FreeRDP here, before each merge.
- **A release trusts that:** it publishes the packages of main's run on its commit, and still waits for that run and for CodeQL.
- **What is left out unless one asks for it:** each package and the package repositories installed in clean containers, and the oldest Rust. `gh workflow run ci.yml -f tests=true` has them, with all tests, before a release that changes the packaging.

## HEVC through the graphics pipeline (2026-12-31, 1.15.0; agreed on anew in 1.16.1)
- **What it is:** HEVC in 4:2:0 and 4:4:4 from a server that sends it, decoded by NVDEC or VA-API and drawn from there, and full colour in two 4:2:0 pictures. Off by default, and offered only where the graphics card decodes it. https://github.com/HLalumiere/rustytsc/pull/81 has its checks.
- **How it is agreed on** (the user, 2027-01-02): by a capability set of our own alone, `0x5254` (`freerdp/src/gfx.rs`, `OURS`). Up to 1.16.0 the versions 11.1 to 11.5 were offered, which Microsoft hasn't written down: a server of theirs could have chosen one, and sent what was never tried. Its number is a small one, as FreeRDP's own are: a server that takes the highest, or anything from 10 on, doesn't come upon it. FreeRDP is unchanged: the answer reads as 11.5 to it.
- **Checks:** unit tests; `gfx-smoke.sh` D13, a server that doesn't know it; real sessions with one that does, encoded by NVIDIA's and AMD's cards, and with an older client or server on the other side, which go on in H.264.
- **To turn it on for all:** one session with Windows where it is turned on, which shows that it takes no notice of our number.
- **Mended in 1.16.2:** HEVC that NVIDIA's card encoded was decoded in software here at many sizes, 3840×2160 among them (not at 1080 or 1440 rows). Our own limit refused it: a surface's stream may have whole blocks more than the surface, and only H.264's 16 rows were allowed for, where HEVC has up to 64 (NVIDIA's encoder takes 32). libavcodec made "Operation not permitted" of that; the log says it now. And the statistics call HEVC by its name.
- **Not tried:** Intel's graphics.

## Proxmox's consoles over VNC (2027-01-01, 1.15.0)
- **What it is:** "Proxmox machine" (`vnc proxmox machine`, General page, VNC): the computer is a Proxmox VE server, and the session the console of one of its machines, by number or name. For machines with the standard display, which have no SPICE, and for containers and serial consoles. How it is built: PROTOCOLS-PLAN.md, V7.
- **The account** is Proxmox's (`root@pam`; without a realm it is `@pam`), or an API token (`ada@pve!name`, its secret as the password); a code is asked for where there is a second factor. Kept under the Proxmox server's name and port, so one saved password does for all its machines. The session keeps the sign-in's ticket (good for two hours) for a connection made again, never the password or a token's secret.
- **Prompt protocol 8:** the second factor's question.
- **Checks:** unit tests of the crate `proxmox` against a stand-in (`crates/proxmox/src/testing.rs`), its parsers with noise too; `proxmox-smoke.sh`, new.
- **Seen with Proxmox VE 9.3.1** (one node, in a virtual machine here): a machine, a container and a serial console; a password, a token, an authenticator's code; a user with rights to some machines; its web service started anew (the session comes back), a machine shut down (the session ends and says so); through the real `ssh`, with the tunnel cut.
- **Not tried:** a cluster of several nodes, a server behind a reverse proxy, older versions of Proxmox, recovery codes and YubiKey codes, other realms (LDAP, OpenID can't sign in this way), the Flatpak.

## Left to do
To build:
- Nothing asked for is waiting.

RemoteApp, still to try (what can be is checked against our own test server):
- **Several programs in one session (1.10.0):** K18 again, since the review's last fixes came after it and change when a shared session logs off; the question where settings differ; `--wait`; the programs started again after a reconnect to a new session; Office programs sharing a session; the programs' icons on GNOME, by a desktop entry. Scarpy19 was asked in #50 to try Office and WinApps on GNOME.
- **Each screen's own scale (1.9.0):** the last review's fixes, with Word; old programs that know nothing of scales; GNOME and sway with real screens.

On this machine:
- **Speed on bare metal:** `scripts/compare-tab.sh` on GNOME with the tabs' shared pictures; video with the host at 60 (`DWMFRAMEINTERVAL` 15), against WSLg's figures of 2026-12-17: a tab at 2560x1360 33 to 50 frames a second (held back by the copies that are gone now), a tab at 1080p 60 to 62, the session's own full screen 37 to 57. And UDP over Wi-Fi.
- **Zero-copy H.264 by VA-API against Windows:** a session drawn on the AMD GPU (the processor's own, off in the firmware settings again since); NVDEC's half passed live.
- **Desktops:** on KDE Plasma, a tab on a monitor at 125 % (a window and full screen passed: D1, 2026-12-27), the notification-area icon (K6) and location (G6). sway on a real screen: nothing tried yet.
- **Live checks left from the three reviews** (the run of 2026-12-21, [archive](archive/STATUS-0.82-1.5.md), passed the others): RemoteApp with cloaked windows; a RemoteApp program that hides its last window (needs one on the test server); a tab whose GPU fails; the drives note in the consent prompt; the frame rate over several monitors; a share link with no browser to open it (#24); a WSLg session window at an odd width on the shm path (#28); printers from a file without the key. The gateway checks need a real gateway (`gateway-smoke.sh` has a stand-in).
- **A Windows round** with the live catalogue as rewritten on 2026-12-27: of its new cases only D1 and K18 have been run.
- **Packages** ([PACKAGES-PLAN.md](archive/PACKAGES-PLAN.md)): the `.deb`s for three releases and the apt and dnf repositories are out since 1.7.0, the AppImage since 1.8.0, Arch's recipe since 1.8.1. The published repositories were tried in containers on 2026-12-27, the upgrade from 1.7.0 to 1.8.0 too. Left: the AUR, once it takes new accounts; the AppImage on GNOME, with AMD or Intel graphics and with a camera; the packages for Ubuntu 24.04, Debian 13 and Fedora on a real desktop. Crates stay `publish = false` until a naming pass.

**A window's size going back and forth on sway:** two sizes given in quick succession, while our first frame is slow to come, can set off a loop: sway takes our late answer to the first as a wish for that size and sends it again, and so on for as long as the window is open. The pointer is then off by the difference. 1.8.4 has it as well (1 run of 4 of `CASES=E3 scripts/input-smoke.sh`, four of them sharing one processor; 0 of 8 on two processors for each pair). To try: act on the newest of the sizes that wait only, in `configure_main`.

Needing a setup we don't have here:
- A Windows computer whose policy allows location (G6: whether Windows uses the position sent).
- Intel's driver for the tabs' shared pictures, and a USB device to give away (L3).
- Smart cards (redirection and logon), serial ports.
- RD Gateway (`/g:` exists, tried against a stand-in only), KDC proxy, Kerberos against a Windows domain's KDC, Entra ID (an Entra-joined host; its token callback needs a C shim, being variadic). A Windows Server VM would give all four: the plan is at the end of this section.

Set aside: B4's one-off drop after leaving fullscreen (2026-12-02 22:36, UDP tunnel up; the server closed the connection after rdpgfx got a PDU of length 0). It hasn't come back in later runs, so it's treated as resolved until it shows up again. If it does: rerun B4 with `--log-filter=com.freerdp.core.multitransport:DEBUG`, then with `--tcp-only`; if it's the tunnel, it's an upstream FreeRDP report.

Open from the security audit of 2026-12-02 ([archive](archive/STATUS-REVIEWS.md#full-security-audit-2026-12-02)):
- **"Verified" publishers.** A file counts as verified when its certificate chains to a trusted authority under OpenSSL's S/MIME-signing purpose. That only changes the name shown: redirections still need `/allow:`.
- **Server redirection** is followed, as mstsc follows it. The new host's certificate is checked, and when it asks for a sign-in in a running session, the question names both computers and nothing saved is filled in (1.5.0). While the connection is being made, FreeRDP passes on the credentials the first computer was given, which farms need.
- **Shared folders:** FreeRDP's drive channel follows symlinks inside a shared folder out of it, as Windows follows junctions.
- **UDP, upstream FreeRDP.** Out-of-order chunks are buffered whatever the datagram size: up to 32767 slots of up to 64 KB, about 2 GB, for up to 16 s.
  - Who can trigger it: the server, or someone on the path who spoofs the server's address and guesses our port. The injected data then fails TLS, which ends the tunnel anyway.
  - The fix: dropping datagrams larger than the negotiated MTU would cap it at about 40 MB. Reported to FreeRDP as a private security advisory (2026-12-02); the maintainers closed it as normal behaviour (by 2026-12-19). Left as it is.
- **Rust dependency advisories** (`cargo audit`, in `scripts/check.sh`): no vulnerabilities, and nothing unmaintained since 2027-01-02, when the title bar's text went from `ttf-parser` (RUSTSEC-2026-0192) to `skrifa`, a feature of `sctk-adwaita`. One crate of ours was withdrawn by its author with no newer one: `field-offset` 0.3.6, which `gtk4` uses.

### A Windows Server VM for the gateway, Kerberos and a feed (planned 2026-12-24)

One VM with Windows Server 2022 or 2025 gives the setup four of the lines above lack: RD Gateway, the KDC proxy, Kerberos against a real KDC, and a feed of desktops and programs. Entra ID is a fifth stage, and optional. The steps are written from memory, not checked against Microsoft's current texts: check each before building. A snapshot before every stage.

1. **The VM.** A fixed address and a name this computer resolves (a line in `/etc/hosts` will do); Remote Desktop on; a plain session from rustytsc first.
2. **A domain, which brings Kerberos.** The VM made the domain controller of a domain to throw away (`lab.test`); everything on a domain controller is for a lab only. Two test users and a group. Tests: signing in with Kerberos from here, `krb5.conf` pointed at the VM.
3. **RD Gateway.** The RD Gateway role; a certificate, self-signed or from a certificate authority on the same VM (for a real chain), its root copied here; one connection policy (who may use the gateway) and one resource policy (which computers they reach); 443 TCP and 3391 UDP open. Tests: `/g:` over each transport the dialog offers (HTTP, WebSocket, RPC, UDP), the gateway's consent message, a certificate that doesn't hold.
4. **The KDC proxy.** The service that comes with the gateway's role, turned on. Tests: Kerberos through the gateway from a client that can't reach the domain controller (`rdgiskdcproxy`).
5. **A feed (RD Web Access).** The Session Host, Connection Broker and Web Access roles as a quick session-based deployment; a collection with a desktop and two or three RemoteApp programs. Nothing in rustytsc reads a feed yet: this stage is where one would be built against. Until then its connection files test signed files and RemoteApp. Without licences it runs for 120 days.
6. **Entra ID (optional; needs the internet and a tenant, a free one will do).** The lab's domain synchronised to the tenant (hybrid join), or the VM enrolled in Azure Arc with its sign-in extension (Server 2025, as far as we know). Tests: `enablerdsaadauth`, once the token callback's C shim and the browser's part exist.

Stages 1 to 3 are an afternoon and test code that is already there; 5 and 6 are grounds for work still to be written.

## Not verified yet
- VNC against servers other than TigerVNC and x11vnc: the live cases for them, V2 to V32 (macOS Screen Sharing, RealVNC, TightVNC, UltraVNC, GNOME Remote Desktop, QEMU; other viewers' `.vnc` files; a link or a file opened from the desktop) are written and none has been run. See "VNC's tests: V5" in the [archive](archive/STATUS-0.82-1.5.md). (Proxmox VE 9.3.1's consoles were tried by hand: above.)
- Kerberos against a Windows domain. With MIT's KDC in a container it signed in by hand, through an SSH tunnel too (1.14.0).
- What hasn't been tried of each release is in the wiki's [Roadmap](https://github.com/HLalumiere/rustytsc/wiki/Roadmap#not-tried-yet), "Not tried yet".
- Linking against a distro FreeRDP (`--features system` on rustytsc-session or freerdp, `freerdp-sys/system` workspace-wide) builds, passes all tests and connects live with Ubuntu 24.04's 3.32.2. Before 3.33 the geometry channel is single-instance, so video redirection (geometry + video) is turned off there; video stays in the desktop graphics stream. FreeRDP's certificate banners ("CERTIFICATE NAME MISMATCH", and a misleading "REMOTE HOST IDENTIFICATION HAS CHANGED" for any certificate not yet stored) are cut to fatal-only in both builds, since our prompt shows the real status; WLOG_LEVEL / WLOG_FILTER bring them back. Verified live on both builds. Before 3.33 the connect callbacks go on the instance (cfg `freerdp_3_33`, from `DEP_FREERDP3_VERSION_MINOR`). Ubuntu's build lacks rdpecam and rdpewa.

## Known problems
- `--forget` with someone else's file that names an SSH tunnel forgets what is kept behind it, though a connection from that file goes without (1.13.0).
- On a monitor too narrow for the untrusted banner's one line, a dialog widened by hand and then made lower than its content loses its bottom edge, by a line of banner (1.2.5).
- Set aside by the user (2026-12-17), back on the list if they show up again: the app's one Wayland error 71 on leaving multi-monitor full screen (seen once, not reproduced under a trace), and the pointer gone for about 10 s after closing a tab while its session disconnects (U14).
- A tab shown again after another shows its last picture for a moment before it catches up (U27, 2026-12-21): the server stops drawing for a tab not shown, and the old picture stands in until its next one arrives. Left so: the alternative is an empty tab for as long.
- Cameras on WSL: over USB/IP, some frames at 1280×720 and every one at 1920×1080 arrive cut short, so the picture stays black at large sizes (Windows' Camera app picks 1080p); 960×540 works. Bare metal isn't affected.
- Remote audio crackling ([issue #1](https://github.com/HLalumiere/rustytsc/issues/1)) is fixed by our own rdpsnd device (see "M4 audio diagnosis" in [the archive](archive/STATUS-M4-M5.md) and PLAN.md, "Audio playback").
