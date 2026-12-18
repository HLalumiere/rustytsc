# Status (2026-12-17)
- Plan: [PLAN.md](PLAN.md). Live tests: [LIVE-TESTS.md](LIVE-TESTS.md), results in [live-results](live-results).
- Finished work, as it was recorded, is in [archive](archive): [M0 to M3 and the live test suite](archive/STATUS-M0-M3.md), [M4 and M5](archive/STATUS-M4-M5.md) (redirection, RemoteApp, sign-in, UDP, auto-reconnect, the command line), [the app, P1 to P4](archive/STATUS-APP-P1-P4.md), [P5 and P6](archive/STATUS-APP-P5-P6.md) (tabs, windows of the app, the test server), [reviews and audits](archive/STATUS-REVIEWS.md).

## Where it stands
Main is at 0.82.0: about 82 % of the project by the 2026-12-17 count (PLAN.md, "Versions"). M0 to M3 are done. Of M4, sound, the microphone, the clipboard, drives, printers, cameras, USB devices and a fixed location are done; of M5, RemoteApp (all but layered popups' transparency), signed files, saved credentials, auto-reconnect and UDP. The app: the dialog, one instance per user, the encrypted directory and the manager (P1 to P4) are done, and so are sessions in tabs and in windows of the app (P5) and moving a session between a tab, a window and full screen (P6), but for the checks listed below.

## Left to do
On this machine:
- **Live runs skipped at the P6 merge (the user, 2026-12-17):** A29, U10 and U18 need a rerun after their case fixes, and U7 after finding why its later starts didn't reach the running rustytsc (handing over works on the headless sway; all WSL shells share one D-Bus session bus). All four run on the test server: `bash tests/live/run.sh --only A29,U7,U10,U18` (lock the keyring before A29).
- **The manager (PLAN.md, "The app" §4), left from its design:** the app's own preferences (start mode, where files open, auto-lock), planned in `~/.config/rustytsc/app.toml`, don't exist yet.
- **P7, the part that isn't bare metal:** tab thumbnails.
- **RemoteApp:** transparency for layered popups (Windows 11's Snap Layouts bar shows black). The `remoteapp-notepad` group (K1 to K8) failed K5, K6 and K1 on 2026-12-08 at midnight; the fixes followed (cc179bb, ef906ca, 91ac2d2) and K10 passed later, but the group hasn't been run again through the runner.
- **MS-RDPEMSC**, the mouse cursor channel: our own client plugin (FreeRDP has only the server side).
- **Location from GeoClue** (a fixed position works).
- **CI** (build, unit tests, clippy and `cargo audit` on every push), then Flatpak, deb and rpm. Crates stay `publish = false` until a naming pass.

Needing a setup we don't have here:
- Smart cards (redirection and logon), serial ports.
- RD Gateway (`/g:` exists, untested), KDC proxy, Kerberos against a real KDC, Entra ID (an Entra-joined host; its token callback needs a C shim, being variadic).
- Monitors left of or above the primary (the framebuffer origin).

Needs a bare-metal Linux desktop: zero-copy H.264 ([#2](https://github.com/HLalumiere/rustytsc/issues/2)), relative mouse, fractional scaling, and Wi-Fi for UDP. Also retest there the video frame rate with the host at 60 (`DWMFRAMEINTERVAL` 15), against the WSLg figures of 2026-12-17: a tab at 2560x1360, held to 33 to 50 by the GPU read-back (and whether handing the app GPU pictures without the copy, the `dmabuf` flag in `ToApp::Hello`, can remove it), a tab at 1080p (60 to 62), and the session's own full-screen window (37 to 57, paced by frame callbacks).

Set aside: B4's one-off drop after leaving fullscreen (2026-12-02 22:36, UDP tunnel up; the server closed the connection after rdpgfx got a PDU of length 0). It hasn't come back in later runs, so it's treated as resolved until it shows up again. If it does: rerun B4 with `--log-filter=com.freerdp.core.multitransport:DEBUG`, then with `--tcp-only`; if it's the tunnel, it's an upstream FreeRDP report.

Open from the security audit of 2026-12-02 ([archive](archive/STATUS-REVIEWS.md#full-security-audit-2026-12-02)):
- **"Verified" publishers.** A file counts as verified when its certificate chains to a trusted authority under OpenSSL's S/MIME-signing purpose. That only changes the name shown: redirections still need `/allow:`.
- **Server redirection** is followed, as mstsc follows it. The new host's certificate is checked, and the credentials prompt now names that host.
- **Shared folders:** FreeRDP's drive channel follows symlinks inside a shared folder out of it, as Windows follows junctions.
- **UDP, upstream FreeRDP.** Out-of-order chunks are buffered whatever the datagram size: up to 32767 slots of up to 64 KB, about 2 GB, for up to 16 s.
  - Who can trigger it: the server, or someone on the path who spoofs the server's address and guesses our port. The injected data then fails TLS, which ends the tunnel anyway.
  - The fix: dropping datagrams larger than the negotiated MTU would cap it at about 40 MB. Reported to FreeRDP as a private security advisory (2026-12-02); waiting on the maintainers.
- **Rust dependency advisories** (`cargo audit`, 2026-12-02, 176 crates): no vulnerabilities. The yanked `pin-project-lite` 0.2.18 (via glib) was updated to 0.2.19. Two warnings remain, both behind `sctk-adwaita` 0.10, which pins `smithay-client-toolkit` 0.19:
  - `memmap2` 0.8.0 (RUSTSEC-2026-0186, unsound): an unchecked range in `advise_range` and `flush_range`. Its only user, `xkbcommon` 0.7, just maps the keymap and calls neither, so it isn't reachable. It goes away with an `smithay-client-toolkit` 0.20+ upgrade, which needs a newer `sctk-adwaita`.
  - `ttf-parser` 0.25.1 (RUSTSEC-2026-0192, unmaintained): parses only the local font the title bar is drawn with, never server data. No maintained replacement yet.

## Not verified yet
- Framebuffer origin with monitors left of or above the primary: it follows xfreerdp's convention, but hasn't been checked against a live server.
- Kerberos against a real KDC: from WSL, DNS can't find the domain's KDC. It needs a host-name target plus krb5.conf or DNS SRV records.
- Linking against a distro FreeRDP (`--features system` on rustytsc-session or freerdp, `freerdp-sys/system` workspace-wide) builds, passes all tests and connects live with Ubuntu 24.04's 3.32.2. Before 3.33 the geometry channel is single-instance, so video redirection (geometry + video) is turned off there; video stays in the desktop graphics stream. FreeRDP's certificate banners ("CERTIFICATE NAME MISMATCH", and a misleading "REMOTE HOST IDENTIFICATION HAS CHANGED" for any certificate not yet stored) are cut to fatal-only in both builds, since our prompt shows the real status; WLOG_LEVEL / WLOG_FILTER bring them back. Verified live on both builds. Before 3.33 the connect callbacks go on the instance (cfg `freerdp_3_33`, from `DEP_FREERDP3_VERSION_MINOR`). Ubuntu's build lacks rdpecam and rdpewa.

## Known problems
- Set aside by the user (2026-12-17), back on the list if they show up again: the app's one Wayland error 71 on leaving multi-monitor full screen (seen once, not reproduced under a trace), and the pointer gone for about 10 s after closing a tab while its session disconnects (U14).
- RemoteApp: screen-sized layered popups (Windows 11's Snap Layouts bar while dragging) show black until layered windows get alpha.
- Cameras on WSL: over USB/IP, some frames at 1280×720 and every one at 1920×1080 arrive cut short, so the picture stays black at large sizes (Windows' Camera app picks 1080p); 960×540 works. Bare metal isn't affected.
- Remote audio crackling ([issue #1](https://github.com/HLalumiere/rustytsc/issues/1)) is fixed by our own rdpsnd device (see "M4 audio diagnosis" and PLAN.md, "Audio playback").

## The app after P6 (branch `manager-close`)
- **Closing the manager with tabs open asks first (2026-12-18):** Cancel, Disconnect (ends their sessions, as closing it did before) or Move to Windows (the default: each tab's session goes on in a window of the app, as the tab bar's button moves one). `Manager::may_close`, called from the window's close request; once answered the window closes again without asking. A window moved from a tab starts at the tab view's size (a tab never shown had no size of its own). The app logs `manager: closing with N tab(s) open asks first` and `manager: closing answered: …`. `scripts/tabs-smoke.sh` checks all three answers with fake sessions on the headless sway (17 checks pass), and live case U23 (group `manager-close`, test server) has you try them: passed live (2026-12-18 17:46; the log has each question and answer in order, and session 1 ended alone before session 2). The fake session and these lines now write each line at once: in the shared log, a line could be cut by another process's.
