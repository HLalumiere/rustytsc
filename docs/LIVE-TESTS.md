# Live test suite

A repeatable full live test of everything rustytsc supports, against a real Windows host. When you ask for "a full live test", Claude builds the client and starts a runner in a Terminal tab. The runner:
1. asks once for the **host and your credentials**, if a chosen case connects (the launcher's own cases, such as the share buttons, don't), and for a **VNC server**, if a chosen case is a VNC one;
2. probes what this machine can do;
3. asks which monitors to use, if a chosen case uses them;
4. runs the catalogue's 91 cases in **66 groups**, one connection each, those that need you first, named after what they test: a group is a shared session's cases, or a case alone ([LIVE-TEST-GROUPS.md](LIVE-TEST-GROUPS.md) walks through them in order);
5. writes each group's `.rdp` file (`.rustytsc` for a VNC group) from scratch and connects once for the whole group.

**What belongs here:** only what Windows itself, real hardware, a real network, your own desktop or an eye can show. What our own test servers can show is a smoke test's (below, and "Retired cases"), and what the log decides is automatic: 36 of the 91 cases need you, 8 of them each for one kind of VNC server.

For each case it shows what to do and what counts as a pass, checks the session log automatically where it can, and asks you to approve each case. Cases that can't work here are marked **skipped, with the reason**, without launching anything. At the end Claude reads the results and reports, then files issues for failures if you want.

Status: **built** (2026-11-30): `crates/livetest` (generator, runner, sanitiser), `tests/live/cases.toml` (the catalogue) and `tests/live/run.sh`; the session has `--credentials-fd` and `--capabilities`. The runner is Rust rather than bash (hidden password input, the credentials pipe, logging while showing, CPU sampling); `run.sh` calls it. If you enter a gateway, every case connects through it. Cases that can share a setup share one connection (`[[session]]` in the catalogue).

## Design

### Pieces
| Piece | Where | What |
|---|---|---|
| Test catalogue | `tests/live/cases.toml` (in the repo) | One entry per case: id, title, area, the `.rdp` keys to write, extra switches, environment, `expect`, what to check in order, each check with the steps that show it (`do`) and what to do once it was seen (`then`) when they aren't obvious (short lines, 100 characters at most, a unit test checks; a command to copy starts with `$ ` and may be longer), automatic log checks, and `requires` (capabilities the case needs; see below) |
| Generator | `crates/livetest` (a small Rust binary using `rdpfile`) | Writes `local/livetest/<id>.rdp` for every case from scratch: the host you typed, the monitor choice, and the case's own keys. mstsc's format (UTF-16LE, BOM, CRLF), except cases that test other encodings. Generated files stay in `local/` (ignored), because they carry your host |
| Capability probe | `rustytsc-session --capabilities` | Prints what this machine offers, one `name: yes/no (reason)` line each (see below), without connecting |
| Runner | `tests/live/run.sh [--only IDS] [--area AREA] [--resume] [--force IDS]` | Interactive, in a Terminal tab: host and credentials, probe, monitor choice, generation, then each case in turn. `--unattended` runs only what needs no one (below) |
| Results | `local/livetest/` (full, with logs), plus a sanitised `docs/live-results/<YYYY-MM-DD_HHMMSS>.md` / `.json` that is committed | Per case: pass, fail or skipped (with the reason), automatic checks, your note, duration; see "Results" below |

### Host and credentials: typed once, never seen by Claude
- **The runner asks** in the Terminal tab:
  - the remote computer (`host` or `host:port`), unless every chosen case runs on the test server (below);
  - optionally an RD Gateway;
  - `DOMAIN\user` and the password (`read -s`).

  It keeps the answers in shell variables for the run only. Nothing is written to disk or to the log, except the host in the generated files under `local/`.
- **How each session gets them:** a new test-only switch, `--credentials-fd=3`. When it's set, the session's first authentication request reads `DOMAIN\user` and the password from that file descriptor instead of `/dev/tty`. A sign-in the remote computer refuses is asked for again before the next session (since 2026-12-25), and isn't the case's failure if saved credentials then signed in. A second account in the pipe answers a refusal (`credentials = "wrong-then-right"`: A2, A36, V9 need nobody to type); with none left, later requests fall back to the normal terminal prompt. A session that signs in again by itself (after a reconnect) does it with what the keyring holds for it since the first sign-in.
- **How the runner passes them:** it feeds the descriptor through a pipe from a shell builtin (`3< <(printf '%s\n%s\n' "$user" "$pass")`), so they never appear in a command line, the environment or a temporary file.
- **Claude only starts the runner** and reads the results file. The credentials travel only inside the runner's shell and the session process, which the existing credential handling then zeroizes.
- **Certificate:** the first case asks the usual certificate question. Answer `a` (always) once and later cases connect without asking.

### The test server: no host or account for what only our side decides
Cases marked `test_server = true` (a session's setup, or a lone case) connect to FreeRDP's Sample server instead of the remote computer: 34 of the 91 (and V1, V26 and V27, VNC cases, to an Xvnc: see "VNC servers" below), listed as *On the test server* in [LIVE-TEST-GROUPS.md](LIVE-TEST-GROUPS.md) and marked "(test server)" in the results. A run of only those asks for no host or account.
- **What it is:** `vendor/FreeRDP/server/Sample`, built once into `~/.cache/rustytsc/test-server` (`scripts/test-server.sh --build-only`, which the runner calls at each start: one built from another FreeRDP than the checkout's is refused, with how to build it again). It takes any account, so what runs is a copy built beside it that listens on 127.0.0.1 only (the Sample itself listens on every interface); FreeRDP's sources are not changed. The runner starts it on 127.0.0.1:33890 with a certificate made for the run, and stops it at the end (it also dies with the runner). Its output goes to `local/livetest/test-server.log`.
- **What it offers:** TLS without NLA, so any account signs in (the runner uses `rustytsc-test`); RemoteFX or NSCodec drawing, not the graphics pipeline; sound and the microphone. No clipboard, drives, printers, USB, RemoteApp or Display Control: the client still loads what it shares, but nothing is registered. It does ask for UDP (the multitransport request), which the client then tries. Its desktop is a grey background with an icon that follows the pointer.
- **Which cases go there:** those whose every check means the same against it: file parsing and trust, consent, credentials and the keyring, options, the window and full screen, the launcher's dialogs. Not those about remote content (video, Notepad, the security screen) or a channel it lacks. A check that would pass for nothing there keeps its case on the remote computer, or is worded for what the client does alone: no drive is *registered* there (the Sample server never asks for devices), but the client still *loads* the drives and printers it shares (`Loading device service drive`), which A9 and A10 check.
- **Its certificate:** accepted ahead, so no question: `--cert-fingerprint` for a session the runner starts, and for the launcher's cases a copy in FreeRDP's store in the launcher's own config folder (`freerdp/server/127.0.0.1_33890.pem`), which its sessions and imported entries find. `certificate_question = true` leaves it out where a case is about the question (A5).
- **Terminal answers:** `answers = [["Password:", "test-server"], …]` (part of a question's text, then the reply). The runner gives the session a terminal of its own, types each reply when its question shows (in whatever order they come, each once) and writes what the terminal showed to the log as `tty:` lines, so checks can read the questions. With an account that is no secret this makes the consent and credentials cases automatic (A5, A18, A19, A27, A33, A35). Only for the test server, never with your own account.
- **Its port:** `RUSTYTSC_LIVE_PORT=N` moves it off 33890, so two live runs can go on side by side (the smoke scripts have ports of their own, 33891 and up: `scripts/smoke.sh --check`) (a value that isn't a port stops the run: it never falls back to 33890); `{host}` in a test-server case's `require_log` or `forbid_log` is its address.
- **Settings of a case's own:** `config = "NAME"` gives the case's session (or launcher) the settings folder `local/livetest/config/NAME` as `XDG_CONFIG_HOME`, emptied at the start of each run (not of a resumed one: the cases done aren't run again) and shared by the cases naming it. What a case remembers there (a consent answer kept with "don't ask again", A33) reaches the cases after it that name the same folder (A34, A35) and no other, and never your own `~/.config/rustytsc/consent`, even in a live run outside the headless environment.

### SPICE: no live cases yet
`scripts/spice-smoke.sh` checks SPICE against QEMU here. A machine to try it against on a Windows computer: [SPICE-ON-WINDOWS.md](SPICE-ON-WINDOWS.md).

### VNC servers: asked for apart
Cases with `protocol = "vnc"` (a session's setup, or a lone case) connect to a VNC server, not to the remote computer: the V cases.
- **The runner asks** for it when a chosen case needs one, after the remote computer: its address (`host` or `host:port`; Enter for none, and its cases are skipped), what it is, a user name (Enter where the server asks for a password alone) and a password (Enter for none). They reach the session as the remote computer's do, through `--credentials-fd`.
- **What it is** keeps a case to the servers it is about. The runner lists the kinds: `apple` (macOS Screen Sharing), `realvnc`, `tightvnc`, `ultravnc`, `gnome` (GNOME Remote Desktop), `qemu` (QEMU's display, or a Proxmox console, which is QEMU's), `wayvnc` (or another server built on neatvnc), `tigervnc`; Enter for another. A case with `requires = ["vnc-apple"]` is skipped on any other, with the reason; a case that requires none runs on every VNC server.
- **Its file** is `local/livetest/<id>.rustytsc`: the address, `rustytsc protocol:s:vnc` and the case's own keys, as the app saves a VNC connection. No gateway line, and no signed file: those are RDP's.
- **A wrong password** (`credentials = "wrong-first"`) has its wrong part first: VNC's own sign-in reads a password's first eight characters.
- **In the results** the server's name and addresses are `<vnc-server>`, the user name `<vnc-user>`; a result holding the password is refused, as for the remote computer's.
- **Its test server:** a VNC case with `test_server = true` (V1) connects to an Xvnc the runner starts on 127.0.0.1:5975 (TigerVNC's, display `:75`; `RUSTYTSC_LIVE_VNC_PORT=N` moves it, to 5901 through 5999), with a password that is no secret (`xvnctest`) and an empty desktop. It isn't ours to build: where TigerVNC isn't installed the case is skipped, except with `SMOKE_REQUIRE_XVNC` set (CI's runner), where the run fails instead. It is there so the runner's own VNC path (the file, the credentials, the sign-in line, the end) is checked with the smoke tests, before each merge; what the session does with a VNC server is `scripts/vnc-smoke.sh`'s to check.

### Unattended: the cases that need no one, as a smoke test
`scripts/live-smoke.sh` runs `livetest run --unattended` in `tests/smoke/headless-env.sh`, a desktop of its own: a private D-Bus bus, throwaway XDG folders (so remembered consent, saved certificates and credentials are the run's own), an unlocked throwaway keyring, PipeWire with a null sink and a virtual microphone where it's installed, and a headless sway. `scripts/check.sh` runs it before each merge, with the other smoke scripts ([SMOKE-PLAN.md](archive/SMOKE-PLAN.md)).
- **Which cases:** the automatic ones that need no remote computer and no VNC server (a test server, or no connection) and no hands. `attended = true` would mark an automatic case that still needs a click or a typed password (none does now); it is left out, with the cases that run after it. `livetest check` counts them.
- **What changes:** nothing is asked and nothing reads the terminal: a session the runner types no answers to gets no terminal (and no stdin), so a question the case didn't expect fails it at once; progress goes to stdout; if the test server doesn't start, the run fails rather than skipping its cases. Monitors are all of them, or `RUSTYTSC_LIVE_MONITORS=0,1`.
- **Results:** `--results-dir DIR` (default `local/livetest`), never `docs/live-results`; logs in `local/livetest/logs`. It exits 1 if a case failed. It keeps no resume state, and leaves a stopped live run's `state.json` alone.
- **The other smoke scripts:** they drive the windows with a virtual keyboard and pointer, and read the session's log, the server's log, sway's window tree and pictures. Each runs itself in `headless-env.sh` and stands in for part of the live cases below, which stay in the catalogue only for what Windows or a real desktop shows (each case's comment in `cases.toml` says which part), or have left it ("Retired cases"):

| Script | Cases |
|---|---|
| `scripts/session-smoke.sh` | A13, A23's screen, B3, B4, B6, B7, C1, D4 |
| `scripts/launcher-smoke.sh` | U1, U2, U3, U4, U5, U7, U9, U10, U11 (and U8's link), U13, U18, U20, U24, U28 (but the drag), R7, R15, R16, R21 (a tooltip closing under the pointer) |
| `scripts/directory-smoke.sh` | U12, U25's manager, U26 (with the fake session), U29, U6's logic; the review of 2026-12-26's #1, #3, #4 and #5 (a half-typed place, an entry changed under its editor, changes not saved); an open connection saved to the directory (W3) |
| `scripts/rail-smoke.sh` | K1, K10, K13, K16, K17, K18 (but Windows' own programs), and K2 to K6 in part, on our own test server's RemoteApp; menus kept on the screen, and the pointer off the windows; Office's shadows, passing styles and restores in two orders (#49, #51, #52); dialogs over their window, whether it takes input (Find and Replace) or not (#56); the same review's #22 (the server restarted) and #27, #28 (a farm that sends the client on) |
| `scripts/gateway-smoke.sh` | A12, A36, and the same review's #6, #9 and #19, through a stand-in gateway (`tests/smoke/fake-gateway.py`) |
| `scripts/tabs-smoke.sh`, `scripts/prefs-smoke.sh` | the manager's tabs (R17); the app's preferences: U24's start mode, files in a tab and the notification area (R18) |
| `scripts/shortcut-smoke.sh` | U19, E4, E5 |
| `scripts/input-smoke.sh` | E1, E2, E3, E6 (in a window, and in the app: U14), G6 (in part), B5, R5 |
| `scripts/outputs-smoke.sh` | B9, C2, C3, C4, C5, U16, U29 (which monitor is primary, and where they are, asked for), R6; B11; a window of the app beside a small first monitor (`SMALL`) |
| `scripts/rt-server-smoke.sh` | A2, A6, A7, A8, A14; an SSH tunnel, with a stand-in for ssh (no live case) |
| `scripts/clip-smoke.sh` | F1, F2, F3, F4, F5, F6, a paste that goes on while something else is copied (F7, no live case of its own), A11, U17 (in part); review findings 32 (R3) and 5, 8 (R4); with `CLIP_FLATPAK=1`, F6 and R4 on the installed Flatpak |
| `scripts/sound-smoke.sh` | G1, G3, G5, G4 and R9 where PipeWire is installed (R9: review findings 12 and 30); V31 against our own RFB test server, playing a tone as QEMU's display sends sound |
| `scripts/display-smoke.sh` | B2, C6, D7, E7, U14 and U15 (resize and pointer; the picture shared on the GPU, and falling back to copies); the scale the server is told (B9); the picture and the server's pointer in a tab at 200 % and 125 %, to the pixel (the review of 2026-12-26's #42: CI has GTK 4.14) |
| `scripts/gfx-smoke.sh` | A1, D1, D3, D6, D12 and H4 (the graphics pipeline on our own test server: EGL, drawing compared with the server's picture, software H.264, frame pacing, a graphics message that can't be followed, the system build) |
| `scripts/classic-smoke.sh` | D9 (classic drawing at 32, 24 and 16 bpp, resizes, the planar fix), R8 (a hidden tab with video: the switch back, memory, the app answering) |
| `scripts/devices-smoke.sh` | I1, I2, L4, L5 (with a stand-in for the desktop's portal), and the server's half of A9 and A10 |
| `scripts/reconnect-smoke.sh` | A24 (sound, the clipboard both ways and the home drive, before the cut and on the connection that comes back); U30 (the notice over a tab, its attempts counting, the picture back with no question) |
| `scripts/consent-smoke.sh` | U25 (R19: an .rtd from someone else, from the command line), A29 (on rt-server without NLA: saved only once the server says the user is signed in; the keyring unlocked through its prompt) |
| `scripts/vnc-smoke.sh`, `scripts/rfb-servers.sh` | V2 to V13 against TigerVNC's Xvnc (and x11vnc, for the crate): each way to sign in that Xvnc has, a wrong password, the picture by pixel, keys by what they type and by scancode, the clipboard, sizes, the pointer's shapes, view only, monitors, a server that goes away; the same review's #15 (a quick resize on a slow link), #38 (a key held from one screen to the other) and #39 |
| `scripts/qemu-heads.sh` (by hand: it needs QEMU) | V22 and V31 in part, V29: a real QEMU's keys by scancode, its sizes, its mouse without a tablet, its sound; V32's two screens (needs a kernel too: `--fetch`) |
| `scripts/flatpak-smoke.sh` | R13, by hand or in CI's flatpak job when started with its tests: the bundle's notification-area icon registered by its unique bus name, which the Flatpak's bus proxy allows (locally: the debug build behind the same proxy rules) |

R3 to R9, R13 and R15 to R18 aren't cases of the catalogue: they check fixes from the code review of 2026-12-19 ([SMOKE-PLAN.md](archive/SMOKE-PLAN.md) lists them). Nor is R21, the crash U24 and U29 met live on 2026-12-21. Two more are cases now: R19 (an `.rtd` from someone else comes in restricted, review finding 7) is U25, and R20 (a remembered consent answer holds only for the same KDC proxy, finding 11) is A33 to A35, which the unattended run covers whole.

- **Our own test server:** `tests/testserver/rt-server.c` (rt-server), for what the Sample can't do: it checks the password with NLA against a SAM file, can offer restricted admin and Remote Credential Guard, and logs a session off, disconnects it or ends it with an error on command. Its channel modules (`tests/testserver/rt-*.c`), each driven by its own smoke script:
  - **the clipboard** (`rt-clip.c`): logs every format list and piece of data the client sends, offers text, 1 MB of text, text past the 64 MiB limit, a picture as CF_DIB, CF_DIBV5 and PNG, HTML, RTF, files and huge files on command, and reads the client's files;
  - **sound** (`rt-sound.c`): plays 20 ms PCM blocks on command, all zeros unless `--sound-tone` allows a 440 Hz tone (only with the run's own PipeWire), and logs the client's confirms: their delay, and the blocks confirmed with none (dropped by the client, or no player); `tests/smoke/tone.py` finds the tone in a recording;
  - **the display** (`rt-display.c`): follows the client's monitor layouts (Display Control, its capabilities sent only once the client opened the channel) with a desktop resize, sends pointer shapes on command on the main channel and the mouse cursor channel, and with `--display-grid` draws known pixels that `tests/smoke/grid.py` checks 1:1;
  - **devices** (`rt-devices.c`): logs each device the client announces (rdpdr) and writes, reads and lists files on a drive on command; with `--location` it also opens the location channel and logs the positions it brings (`--location-no-ready` withholds Server Ready).

  `scripts/test-server.sh --build-rt-server` builds it in seconds once the test server's FreeRDP tree is built (the first time, minutes), against the test server's libraries and the FreeRDP headers of the same revision; `tests/smoke/rt-server.sh` starts it for `rt-server-smoke.sh`.

### Capabilities and skips
Before any case runs, the runner calls `rustytsc-session --capabilities` and checks the local build. Each capability is yes or no with a reason:

| Capability | Decided by | No on WSLg because |
|---|---|---|
| `gpu` | EGL context can be created (the same probe the session uses) | (yes on WSLg) |
| `decode-cuda`, `decode-vaapi` | `media::H264Decoder::open` for that backend | VA-API: the D3D12 VA driver fails to initialise |
| `shortcut-inhibit` | the compositor offers `zwp_keyboard_shortcuts_inhibit_manager_v1` | not offered |
| `pointer-lock` | the compositor offers pointer constraints and relative pointer, **and** isn't WSLg | WSLg accepts locks but never applies them |
| `fractional-scale` | `wp_fractional_scale_manager_v1`, and an output with a non-integer scale | WSLg outputs are integer-scaled |
| `multi-monitor` | two or more monitors chosen (see below) | (depends on your choice) |
| `system-freerdp` | `pkg-config freerdp3` finds FreeRDP 3 and the `--features system` build succeeds | (only if not installed) |
| `bare-metal` | not WSL (no `/dev/dxg`) | WSL |
| `toplevel-icon` | the compositor offers `xdg_toplevel_icon_manager_v1` (window icons from pixels) | not offered |
| `gnome` | the desktop is GNOME or built on its shell (`XDG_CURRENT_DESKTOP`) | another desktop: RemoteApp windows are held at the remote window's size there |
| `desktop-entry` | rustytsc's desktop entry is installed where the compositor reads it, and its program is there (`scripts/install-desktop.sh`, with `--user` on a desktop other than WSLg; without it GNOME asks about shortcuts for every window) | (until installed with sudo; WSLg reads only `/usr/share` and `/usr/local/share`) |
| `launcher` | the `rustytsc` launcher is built next to the debug session (`scripts/cargo.sh build -p rustytsc`) | (until built) |
| `printers` | `lpstat -e` lists at least one CUPS queue (the runner counts them; names stay out of the results) | (until CUPS and a printer are installed) |
| `camera` | a `/dev/video*` device | (until a camera is attached: `usbipd attach --wsl`) |
| `usb-device` | a USB device in `/sys/bus/usb/devices` that isn't a hub, keyboard, mouse, storage or smart card (on the device or any interface); the first one fills `{usb_device}` as `vid:pid` | (until a device is attached: `usbipd attach --wsl`) |

A case whose `requires` aren't met is recorded as **skipped** with the probe's reason, for example "skipped: needs pointer-lock (WSLg accepts locks but never applies them)". Nothing is launched and no verdict is asked. `run.sh --force <id>` runs it anyway. A `requires` that no capability is named, or an id in `--only` or `--force` that no case has, stops the run before its first case: it is a typing mistake, and the case would never run.

### Monitors
After the probe, the runner runs `rustytsc-session /l` and shows the list (id, size, position, scale, primary). It then asks which ids to use for the multi-monitor cases (for example `0,1`; Enter means all).
- **Two or more chosen:** they go into `selectedmonitors` for C2, and with three or more C3 uses two of them.
- **One chosen, or only one monitor exists:** every multi-monitor case is skipped with "skipped: one monitor selected".

### Results: committed without host or credentials
- **Working copy:** during a run, the full results and the session logs stay in `local/livetest/`. They contain your host, so they are never committed.
- **Committed copy:** at the end, the runner writes a sanitised copy to `docs/live-results/<YYYY-MM-DD_HHMMSS>.md` and `.json`, labelled with the date and time only. It contains:
  - each case's id, title, verdict, skip reason, automatic-check results, duration and your note;
  - the probe's capabilities;
  - the monitor layout (sizes and positions only);
  - the client's commit hash and build type.

  The sanitiser removes the host, port, gateway, domain and username (and the host's and the gateway's DNS names, short names and IP addresses, and a `user@realm` account's short domain, `CORP` of `corp.example`) from every field that can hold them, including your notes and any log excerpt. The IP addresses are those the names have at the start of the run and at its end; any other computer's address goes too, written `<address>`. A shared USB device's id goes as well. It also removes this machine's own names, which log lines and skip reasons carry: your home folder (written `~`), your login name and the machine's host name. It fails the write rather than commit something it can't clean, and it never writes results that hold the password (typed into a note, say): it stops instead, and the full results stay in `local/livetest/`. Unit tests feed it text seeded with those values.
- Claude commits and pushes the sanitised files after each full run.

### Groups
A `[[session]]` in the catalogue holds one setup (keys, switches, environment, credentials, build) and lists its cases in run order; those cases name no setup of their own. Every other case is a group of one, named by its `group` (for example `wrong-password`). The runner runs a group where its first case appears in the file. The eight shared sessions (*test server*: on the test server):

| Session | Setup | Cases |
|---|---|---|
| `windowed-desktop` | 1600×900 window, the statistics open; the clipboard, drives (`*;C:\;/tmp;/no/such/folder`), printers, the microphone, cameras and location allowed; odd lines; clipboard and statistics logs | A1, H5, I2, D2, D8, D1, E1, F1, J1, G6, L1 |
| `multi-monitor` | the chosen monitors | C2 |
| `remoteapp-notepad` | `--app=notepad`, `--test-drop=tcp:60` (terminal: a RemoteApp session has no test panel) | K10, K13, K2, K3, K6, K1 |
| `test-server-window` | *test server*; a 1600×900 window, the same redirections and odd lines, the bar unpinned, keyboardhook 2 | B8, H2, G8, A10 |
| `vnc-desktop` | your VNC server; 1280×800 window, `--allow=clipboard`, `--stats` | V2, V4, V24 |
| `fixed-size-utf8-file` | *test server*; UTF-8 file, its address unreachable and `/v:` the host, fixed 1280×720 with smart sizing | A4, H1, B1 |
| `untrusted-audio` | *test server*; every redirection asked for, none allowed, audio off | G7, G2, A9 |
| `public-computer` | *test server*; `/public`; the runner says `y` to the certificate question and types an account | A5, A27 |

A case joins a session only if its checks hold in that setup, and only with cases that start the session as it does (`launcher`, `shared_instance`, `consent`, `before`: `livetest check` says so). `kill = "app"` or `"session"` has the runner kill that part (SIGKILL) once the app says the session connected, then check that the other one still runs when the case's lines have come (P6: the app and its sessions survive each other); after a killed app it ends the session left behind itself. A case that needs what an earlier one left (A34 and A35 need the answer A33 kept) names it in `after`; picked without it, the runner adds it and says so. If it fails or is skipped, the cases after it are skipped, saying why (A35 would pass for nothing after an A33 that kept no answer); `--force` runs them all the same. A launcher case that gives a directory option (`--manager`, `--connect=`, `--import=`, `--list`, `--directory-password`) sets `no_connect = true`, as the launcher takes no file with one: `livetest check` says so. When a log check depends on the setup, it is worded for the shared one (I1 and I2 share one drive line).

**Automatic cases** (`auto = true`, 55 of the 91; 37 of them run unattended) are those the log decides alone: a sign-in, a log line, a backend that must or mustn't load, a skipped drive. The runner asks no verdict for them. It waits until the session signs in (its own `signed in to the remote computer` line, which shows whatever FreeRDP's log levels are) and the case's required lines appear, or the session ends, or 2 minutes pass, then judges from the checks. When the case is the group's last, it closes the session itself. The group guide names them without steps, and all but those in a session of yours run after the last case that needs you.

**Quiet console:** the session's output goes only to the log. The certificate question, its details, and the sign-in prompts write to the terminal directly, so they still show. When a session ends unexpectedly, the runner prints how it ended (exit code or signal) and its last non-INFO log lines.

**Test panel:** a case that needs you shows in the session window itself, so fullscreen and multi-monitor cases can be followed without the terminal. The runner passes `--test-fd=4,5` and talks to the session over those two pipes (messages in `crates/panelproto`). The session (`app/testpanel.rs`) shows a panel at the top right of its main window with:
- the case's checks in order: each one's steps (–) when they aren't obvious, then what to see (→), then what to close or put back, if anything; and a **Done** button (D5: **Sample CPU**);
- then the automatic checks and **Pass / Fail / Skip / Retry**.

Ctrl+Alt+Shift+F11 moves it to the bottom right or hides it. After the verdict on a group's last case, the runner asks the session to disconnect, so its exit status is still checked. The terminal keeps working alongside: Enter for Done, `p`/`f`/`s`/`r` for the verdict, then a note. `terminal = true` keeps a case out of the panel: the RemoteApp cases that have no main window.

### Each group, as the runner runs it
1. **Check `requires`** for each case against the probe; skip with the reason if one is missing. If every case is skipped, nothing connects.
2. **Launch once:** `rustytsc-session local/livetest/<id>.rdp <switches>`, with the group's environment and the credentials pipe, output captured to `local/livetest/logs/session-<group>.log` (a case alone: `<id>.log`). If the session can't start (its file can't be written, a launcher case's `before` command fails, the program doesn't run), the case fails with the reason as its check "the session started", and the run goes on: the next case connects anew, and `--resume` doesn't stop at that case again.
3. **Each case in turn:** the runner shows its title, what you'll do and the pass criteria. You test, then:
   - **not the last case:** press Enter in the runner, with the session still open;
   - **the last case:** close the session (the bar's close button, the window's close, or Ctrl+C in the tab), or let it end itself (a server disconnect, an expected failure).
4. **Automatic checks:**
   - required and forbidden lines, against the whole log so far, e.g. `graphics: GPU pipeline`, no `Loaded pulse backend for rdpsnd`;
   - `panicked` and `ERROR` outside an allow-list, in the case's own part of the log (also saved as `logs/<id>.log`);
   - the exit status, for the group's last case; any earlier case fails "session still open" if the session ended during it.
5. **Your verdict:** `[p]ass / [f]ail / [s]kip (with a reason) / [r]etry`, plus a one-line note. A failed automatic check doesn't decide the case: the runner shows which check failed and the matching log lines first, then still asks you.
6. **Results** are written per case (with its `session`), then the next case starts. If the session ended before the group's last case, the runner connects again for the rest. `r` (retry) repeats the case in the same session, or reconnects.

You can stop and resume (`run.sh --resume`), or run chosen cases again (`run.sh --only A1,D2`). Host and credentials are asked again on each run, since they are never stored. A run started without `--resume` after one that was stopped asks whether to keep that run's verdicts in its report; the cases it runs again get new ones.

## Test catalogue

"Auto" lists log checks. The runner passes `--connect-untrusted` to every session except the consent cases (A18, A19, A31, A33 to A35), so the others connect their file without the question (still restricted). Every case also requires: no panic, no `ERROR` outside its allow-list, and a clean exit. "Requires" lists capabilities beyond a working connection; a missing one makes the case skipped.

### A. Connection and sign-in
| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| A1 basic | session `windowed-desktop` | Answer `a` at the first certificate question | It signs in to Windows, drawn on the GPU | `rendering with EGL/GLES`, `graphics: GPU pipeline`, `signed in` (auto) | gpu |
| A2 wrong password | the runner gives a wrong password, then yours | | Windows' refusal, asked again, then it connects | `signed in` (auto) | |
| A4 `/v:` override | session `fixed-size-utf8-file`: the file's address unreachable, `/v:<host>` | | Connects to the `/v:` host | `connecting to <host>` | |
| A5 `/public` | session `public-computer` (test server) | | No "always" option; nothing is saved to the known-hosts store | `Connect anyway? [y]es, [N]o:`, never `[a]lways` (auto) | |
| A6 `/admin` | `/admin` | | Connects to the console session, or the server refuses clearly | | |
| A7 `/restrictedAdmin` | `/restrictedAdmin` | | Connects, or fails with the server's reason (host policy); no crash | | |
| A8 `/remoteGuard` | `/remoteGuard` | | Connects, or fails with the server's reason (host policy); no crash | | |
| A9 untrusted file: redirections off | session `untrusted-audio` (test server): every redirection asked for, none allowed | | The trust summary lists them and says they're off; no drive service loads | `Requests access to:`, `redirections from this file are off`; never `Loading device service drive` (auto) | |
| A10 `--allow` keeps only what it names | session `test-server-window` (test server): `--allow=clipboard,drives,microphone`, a printer asked for | | The drives load; no printer does | `allowed from this file`, `Loading device service drive`; never `Loading device service printer` (auto) | |
| A12 RD Gateway | the gateway you entered | | Connects through the gateway | `signed in to the remote computer` (auto) | gateway |
| A16 reconnect after UDP breaks | `--test-drop=udp:20` | | The UDP tunnel's socket is cut; the session comes back | `tunnel ready`, `test: cut 1 UDP socket`, `reconnected` (auto) | UDP to the host |
| A17 reconnect off | `autoreconnection enabled:i:0`, `--test-drop=tcp:15` | | The session ends with an error, no retry | `Connection failed`; never `reconnecting:`; exit ≠ 0 (auto) | |
| A18 consent: no | `drivestoredirect:s:*`, no `--connect-untrusted` (test server; the runner answers Enter, then `n`) | | Doesn't connect; says the file wasn't accepted | `not connecting: the file wasn't accepted`; never `signed in`; exit ≠ 0 (auto) | |
| A19 consent: allow one | clipboard and drives asked for, no `--connect-untrusted` (test server; the runner answers `1`, `y`, then no at "Don't ask again") | | Connects with the clipboard only | `allowed from this file: [Clipboard]`, `signed in` (auto) | |
| A20 `--check` | `redirectclipboard:i:1`, `drivestoredirect:s:*`; `--check --allow=clipboard --set=audiomode:i:2` | | Prints the summary and exits without connecting | `Requests access to: Clipboard`, `Untrusted: allowed with --allow: Clipboard.`, `Set: audiomode:i:2`, no `signed in` (auto) |
| A21 `--set` | `--set="autoreconnection enabled:i:0"`, `--test-drop=tcp:15` | | As A17: the session ends with an error, no retry | `Connection failed`, no `reconnecting: attempt`, exit nonzero (auto) |
| A22 `--version` | no connection | | Prints both versions | `rustytsc-session `, ` (FreeRDP 3.` (auto) |
| A23 `--title`, `--stats` | `--title="rustytsc live test" --stats --debug=stats` (test server) | Nothing (automatic; session-smoke checks the screen) | The title reads "rustytsc live test"; the overlay is already open | `stats: Renderer` |
| A27 `/public` | session `public-computer`, after A5 (test server; after a save: consent-smoke) | | Asks for an account; doesn't offer to remember | `keyring: not used (/public)`, `signed in`; never `with the saved credentials` or `keyring: saved` (auto) |
| A30 auto-reconnect (test server) | `--test-drop=tcp:10` | | The session comes back by itself, with no prompt | `test: cut 1 TCP socket`, `reconnecting: attempt 1 of 20`, `reconnected` (auto) | |
| A31 consent names the alternate address | `full address:s:intranet.invalid`, `alternate full address` the test server, a drive asked for, no `--connect-untrusted` (the runner answers none, then `n`) | | The question names the alternate address as the computer, the full address as not used | `Remote computer: 127.0.0.1:33890 (the file's alternate address)`, `Full address, not used: intranet.invalid`, `Connect to 127.0.0.1?`; never `signed in`; exit ≠ 0 (auto) | |
| A32 `--check` names the alternate address | as A31, `--check` | | The summary names the alternate address, the full address as not used | the same two lines; never `signed in` (auto) | |
| A33 consent: don't ask again | clipboard and drives asked for, no `--connect-untrusted`, a settings folder of its own (`config = "consent-kdc"`, test server; the runner answers `1`, `y`, then `y` at "Don't ask again") | | Connects with the clipboard only, the answer kept | `allowed from this file: [Clipboard]`, `consent: won't ask again for 127.0.0.1:…`, `signed in`; never `consent: not asking` (auto) | |
| A34 consent remembered | as A33, after it, the same folder | | Connects without the question, the clipboard allowed | `consent: not asking: you said not to ask again for 127.0.0.1:…`, `allowed from this file: [Clipboard]`, `signed in`; never `Allow which?` or `drives: sharing` (auto) | |
| A35 consent asked again for a KDC proxy | as A33 plus `kdcproxyname:s:https://kdc.invalid/KdcProxy`, after it, the same folder (the runner answers none, then `n`) | | Asked again: the remembered answer was for no KDC proxy | `KDC proxy: https://kdc.invalid/KdcProxy`, `Allow which?`, `not connecting: the file wasn't accepted`; never `consent: not asking` or `signed in`; exit ≠ 0 (auto) | |
| A36 a wrong password through the gateway | as A12, a wrong password, then yours | | The gateway's refusal, asked again, then it connects | `signed in` (auto) | gateway |

### B. Display and window
| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| B1 file size | `desktopwidth:i:1280`, `desktopheight:i:720`, `screen mode id:i:1` | | Window and desktop are 1280×720 | | |
| B8 your desktop's window | session `test-server-window` | The title bar's buttons, edges and menu; the taskbar; Ctrl+Alt+Enter; the bar; Alt+Tab | Decorations, icon and full screen right; shortcuts go to the remote in full screen only | | |
| B12 a small desktop scaled | an 800×600 desktop, `smart sizing:i:1`, `dynamic resolution:i:0` (group `scaled-desktop`) | A window with text there; maximize; drag the corner slowly; make it smaller than 800×600 | Larger text with crisp edges, nothing smeared; lines of an even width at every size, no shimmer; smaller, smooth | | |

### C. Multi-monitor (with the monitors you chose)
| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| C2 several monitors | session `multi-monitor`: `use multimon:i:1`, `selectedmonitors:s:<chosen>`, fullscreen | Drag a window across, a video on each; disconnect a monitor, then bring it back | One window and taskbar per monitor, the clock and tray on the primary one, seamless drag; the layout follows the monitors | `multi-monitor across`, `monitors changed:` | monitors2 |
| C3 subset | `selectedmonitors:s:<two of the chosen>` (only when three or more were chosen) | | Only those monitors are used | | 3 monitors chosen |

### D. Graphics and video
| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| D1 desktop drawing | session `windowed-desktop` | Menus, text, dragging, scrolling; resize, maximize, restore; a scaled monitor | No garbage or stale regions (Progressive, Planar, ClearCodec, cache, copies); the desktop follows the window; sharp, at the monitor's scale | `graphics: GPU pipeline` | gpu |
| D2 a video with sound | session `windowed-desktop` | A YouTube video full screen for 30 s, then in its window with Notepad dragged over it; minimize and restore | Smooth, right colours, in step; no pointer over it; "H.264 AVC444v2" (needs the host's AVC444 policy), decoded on the GPU, 0 underruns | `Loaded rustytsc backend for rdpsnd`; never `decoding in software` | gpu, gpu-decode |
| D4 without a GPU | `--renderer=shm`, `--audio-backend=freerdp`, `--tcp-only`, `--stats` (group `cpu-drawing`) | The desktop, and a video with sound | Everything right through FreeRDP's own drawing and sound; Renderer "shm (CPU copy)", Audio not playing | `Loaded pulse backend for rdpsnd`; no `graphics: GPU pipeline` | |
| D5 performance | release build, D2 setup | Runner samples CPU for 15 s | ≤ 15% of one core here (baseline 11.5% on the dev machine); the figure is shown before your verdict | numeric | gpu |
| D8 zero-copy | session `windowed-desktop`, after D2's video | | D2's video was drawn from the decoder's memory | `drawn from the decoder's memory`; no falling back to copies or software (auto) | gpu, gpu-decode, bare-metal |
| D9 classic drawing | 1600×900 window, `--set=rustytsc graphics pipeline:i:0` | Use the desktop; resize the window and use it again | Correct before and after the resize (classic bitmaps; the planar decoder grows with the pictures) | no `graphics: GPU pipeline`, no `decompress_planar failed` | |
| D10 failures under a video | 1600×900 window, `--stats`, `--test-decoder-fail`, `--test-drop=tcp:120` (group `failures-under-video`) | Notepad beside a YouTube video with sound; let it play until the cut | The decoder's failure: at most one stop of about 2 seconds, the still parts right. The cut: "Reconnecting to … Attempt 1 of 20", then the same session, sound included, with no question | `graphics: asking the server to start the graphics anew`, `test: cut 1 TCP socket`, `reconnected` | gpu, gpu-decode |
| D11 H.264 on the CPU, sharper colour | 1600×900 window, `--decoder=software`, `--set=rustytsc avc444:i:0`, `--set=rustytsc guided colour:i:1`, `--stats`, `--debug=frames` (group `software-decoding`) | A video in a window, with coloured captions or a logo; pause on coloured text on a coloured ground | "H.264 AVC420", Decode software; the video's colours right, nothing shifted; coloured letters and thin lines keep their colour to the edge | `with the brightness as a guide` | gpu |

### E. Input
| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| E1 keyboard, mouse, pointer | session `windowed-desktop` | Type in Notepad (AltGr, dead keys); back and forward buttons; the pointer over text, edges, links; Ctrl+Alt+M on a page that takes the mouse (mdn.github.io/dom-examples/pointer-lock) | The server's layout makes the right characters, nothing sticks; shapes as on Windows, no lag; the pointer locked while the page has it | `mouse cursor channel: open` | |
| E1 layout check | Manual: save and reopen a desktop and a Notepad RemoteApp connection, local and remote layouts different | In Local Resources → Keyboard try 0, then a different Windows layout ID (1034 for Spanish), reconnecting each time. Enable local text and retry in a tab, a window and RemoteApp. Type symbols, Shift and AltGr, hold a letter (including on KDE), try Ctrl+A, Alt+F, arrows and Enter. Change focus and return. | Defaults keep the remote layout. Windows receives the requested layout on a fresh session. With local text, characters follow the local layout, repeat stops on release, shortcuts and navigation still work. Turning off advanced Unicode input disables local text without losing the choice. | | |

### F. Clipboard
| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| F1 the clipboard and files | session `windowed-desktop`, music playing on the remote | Text, a picture, a Word table and files each way, a large one while something else is copied; a file onto the home drive | All arrive whole, with Windows' own programs; the music never skips | `remote Image data:`, `remote Rtf data:`, `remote Files data:`, `server pastes format 0xc0f0`, `0xc0f1` and `0xc0f3`, `registered [    drive] device #1:  home` | |

### G. Audio
| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| G2 audio off | `audiomode:i:2` | | No sound; no audio channel | no `Loaded ... backend for rdpsnd` | |
| G6 microphone and place | session `windowed-desktop` | Settings › Sound › Input, and speak; PowerShell's GeoCoordinateWatcher | Remote Audio listed, its level moves; a place near you (skip that check if location is off; keep the coordinates out of the note) | `Loaded pulse backend for audin` | |
| G7 microphone not allowed | `audiocapturemode:i:1`, no `--allow` | Sound settings Input | No Remote Audio microphone | no `Loaded pulse backend for audin` | |
| G8 audio by default | no `audiomode` key | Play sound | Plays locally (mstsc default) | `Loaded rustytsc backend for rdpsnd`; no `Loaded fake backend` | |

### I. Drives
| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| I2 folder by path | the same list | This PC: the _tmp drive | _tmp shows /tmp; the missing folder doesn't stop the connection | `removable media, /tmp;`, `/no/such/folder (no such folder)`, `_tmp (type` | |
| I3 drive names that are drives | `drivestoredirect:s:*(/tmp);/tmp(*);%(/tmp);DynamicDrives(/tmp);work(/tmp)`, `--allow=drives` (test server) | | Only `work(/tmp)` is shared: FreeRDP would share both sides of the others | `drives: sharing work(/tmp); skipped *(/tmp) (not a plain name)`, `Loading device service drive [work]`; never `[home]`, `[_tmp]`, `[*]` or `[gvfs]` (auto) | |

### J. Printers
| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| J1 print | session `windowed-desktop` | Print from remote Notepad to the redirected default printer | Local printers listed, the default marked; the page comes out locally (cups-pdf: `~/PDF`) | `registered [  printer]` | printers |

### L. Cameras, USB devices and location
| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| L1 the camera | session `windowed-desktop` | Settings, Privacy & security, Camera; then the Camera app | The local camera is listed, with a live preview (on WSL, the Camera app may stay black: USB/IP cuts frames from about 1280×720 up) | `cameras: sharing all`, `Loaded v4l HAL for ecam` | camera |
| L2 cameras stay local as USB | `camerastoredirect:s:*`, `usbdevicestoredirect:s:*`, `--allow=cameras,usb` (test server) | | USB `*` shares devices now and later, keeping input, sound, storage, hubs, smart cards, wireless adapters and cameras local | the hot-plug note naming cameras (auto) | |
| L3 one USB device by ID | `usbdevicestoredirect:s:{usb_device}` (never an input, storage, hub or smart-card device), `--allow=usb` | Device Manager on the remote | The device shows on the remote and works; back locally afterwards | `usb: sharing `; never `usb: can't open` | usb-device |

**USB devices need write access:** libusb opens `/dev/bus/usb/BBB/DDD`, which is root's by default. A udev rule gives it to your group, for example for the device `0bda:5856`, in `/etc/udev/rules.d/70-rustytsc-usb.rules`: `SUBSYSTEM=="usb", ENV{DEVTYPE}=="usb_device", ATTR{idVendor}=="0bda", ATTR{idProduct}=="5856", GROUP="plugdev", MODE="0664"`, then `sudo udevadm control --reload && sudo udevadm trigger` (or re-attach the device). The session says `usb: can't open ...` when it lacks access.

**On the host:** Windows blocks USB redirection by default: set the policy "Do not allow supported Plug and Play device redirection" (Remote Desktop Session Host, Device and Resource Redirection) to Disabled, or the server never opens the `URBDRC` channel.

**On WSL:** devices reach Linux through usbipd-win (`usbipd bind --busid X` once as administrator, then `usbipd attach --wsl --busid X`; Windows can't use the device meanwhile). Cameras need `uvcvideo` (`sudo modprobe uvcvideo` if `/dev/video0` doesn't show).

### H. Files and robustness
| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| H1 UTF-8 file | A1's file written as UTF-8 without a BOM | | Same as A1 | | |
| H2 unknown keys | A1 plus unknown and odd keys, and a duplicate key | | Connects; unknown keys ignored | | |
| H3 hostile values | absurd sizes (`desktopwidth:i:99999`), negative and garbage values | | Clamped or rejected with a message; never a crash | | |
| H4 system FreeRDP | A1 with the `--features system` build | Short desktop use | Same as A1 and D1, and the log shows the system library | | system-freerdp |
| H5 reliable UDP | session `windowed-desktop`; the server offers UDP | | The reliable UDP tunnel comes up; the overlay's Transport line says TCP + reliable UDP | `transport: reliable UDP tunnel ready` | |
| H6 signed file | the case's file signed by the run's throwaway certificate | | The summary names the signer as untrusted ("Publisher: unknown (signed by rustytsc live test, ...)"); it connects | that line, `signed in to the remote computer` | |
| H7 tampered signed file | H6, then `drivestoredirect:s:*` added after signing | | "the file's signature is invalid"; it doesn't connect | that line, `drivestoredirect`; exit ≠ 0 | |
| H8 TCP only | `--tcp-only` (test server: the Sample server asks for UDP) | | Connects over TCP alone, without trying UDP | `transport: TCP only`, `signed in`; never `setting up a reliable UDP tunnel` or `tunnel ready` (auto) | |

### K. RemoteApp
| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| K2 menus | session `remoteapp-notepad` (terminal) | File, Edit and View several times each; click into View › Zoom; Edit in a small Notepad, then in one low on the screen, and a right click there; the pointer off the window from a button | At once, never black first, with a thin grey border; the submenu stays; whole past the window's edge, and on the screen (not on WSLg); the button's highlight goes | | |
| K3 moving and sizes | session `remoteapp-notepad` (terminal) | Drag the title bar, edges and corners; maximize, minimize, restore; GNOME's tiling; a screen at 200 % (optional) | Follows the pointer, picture whole, no bands; refused sizes put right within a second; clicks land where shown | | |
| K6 dialogs, two windows, focus | session `remoteapp-notepad` (terminal) | Save as; click repeatedly on Notepad beside the dialog, and scroll over it; a local window and back with Alt+Tab, then Tab and Esc; a second Notepad; Ctrl held from one to the other | The dialog stays above Notepad and nothing in it changes; Tab moves within it, Esc closes it, and typing works in Notepad again; each window its own text and focus; Notepad's own icon where the desktop takes one | | |
| K1 other screens, and the end | session `remoteapp-notepad`, last (terminal) | Ctrl+Alt+End, Escape; close Notepad with its ×, Don't save | A notification tells of the security screen after about 5 s, and goes; then the session is logged off within about 2 s and the client exits | `shows a screen that isn't the program's`, `The remote session was logged off.`; never `the server didn't log off` | |
| K10 icons from the host | session `remoteapp-notepad` | | The server sends Notepad's icons | `remoteapp: the remote computer sends window icons` (auto) | |
| K13 maximized through a reconnect | session `remoteapp-notepad`, first (terminal) | Maximize Notepad within a minute; after the reconnect, type, restore, maximize | It ends above the taskbar before and after | `test: cut 1 TCP socket`, `reconnected` | |
| K16 a program that doesn't start | `--app=\|\|rustytsc-no-such-program` | | No window; the session ends, naming the program and the reason | `didn't start:` (auto) | |
| K18 two programs in one session | `rustytsc --manager`, the case's file (Notepad) imported into a throwaway `XDG_DATA_HOME`; the clipboard allowed | Duplicate the entry for Paint; both open over one connection with one sign-in; copy between them; close one, the other stays; open one again within 10 s; then "Never share a RemoteApp session": a connection of its own | `its program 1 started`, `The remote session was logged off.` | |
| K19 RemoteApp restore (by hand: not in the runner) | Disposable Windows account, `notepad.exe` with a test file as argument and Paint with the same restore setting; disable Notepad's own session restore | Cut the network briefly: both windows return once. Cut it again, sign out the disposable session from another account, reconnect. Repeat for each setting: original launches reopen the file; confirmed programs reopen once without the file if Windows identified them; reopen nothing disconnects, with a notification. Request another program during the break: it still opens with its arguments. | `the connection came back to a new session`; with nothing queued or restored, `no programs to start; disconnecting` | |

### U. The launcher and its dialogs
Every U case starts `rustytsc` (the launcher) with `--session-binary` and `--session-output=inherit`, so the session's output lands in the case's log, and with its own settings folder (`XDG_CONFIG_HOME=local/livetest/launcher-config`, emptied at the start of each run): FreeRDP's certificate store, the remembered consent answers, the recent computers, Default.rdp and the list of files rustytsc saved start empty, and your own `~/.config` is never touched. The runner's switches (`--test-fd`, `--credentials-fd`, `--connect-untrusted`) go through the launcher to the session.

| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| U8 the app's look | `rustytsc`, no server (group `app-look`) | ☰ › Appearance; Show Options; the footer's links; Connections…; `xdg-open vnc://…`; a saved file from the file manager | Titles, icons, light and dark right; rows and tooltips read well; links and files open in the running rustytsc | | launcher |
| U14 the app on Windows | `rustytsc --manager`, the case's file imported into a throwaway `XDG_DATA_HOME`; the clipboard allowed, keyboardhook 1 | A tab: type, lock keys, copy, shortcuts, resize, a video with the tab hidden; its own window, full screen, back; the network off for 20 s | Sharp at each size, the pointer as large as your own; the same session throughout; "Reconnecting…" over the picture, then back with no question | `host: Locks`, `tab: shortcuts asked for the remote computer`, `reconnecting: attempt 1 of 20`, `reconnected` | launcher |
| U21 the app dies | test server; the case's file opened with `rustytsc` (a window of the app); `kill = "app"` | | The session moves to a window of its own and stays connected | `runner: killed the app`, `host: the app went away; the session moves to a window of its own`; never `Connection failed`; the session still runs (auto) | |
| U22 a session crashes | test server; as U21; `kill = "session"` | | The app stays and shows "The connection to … ended unexpectedly." | `runner: killed session 1`, `session 1: exited (signal 9)`, `error shown: The connection to … ended unexpectedly`; the app still runs (auto) | |

### S. Settings in the file (`rustytsc` keys)
The session's own options and FreeRDP settings with no `.rdp` key are `rustytsc ...` keys (docs/PLAN.md, "The app", 2.2). A file you wrote applies them all; an untrusted one loses those that could weaken security or touch local files (a proxy, protocols, TLS, Kerberos, accepted certificates, logging), while the rest (the renderer, the statistics overlay, codecs) still apply.

| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| S1 trusted file | `--trust-file`; `rustytsc renderer:s:shm`, statistics on, `rustytsc debug:s:stats` | | Draws on the CPU; the statistics are logged | `signed in`, `stats: `; never `rendering with EGL/GLES` or `EGL unavailable` (auto) | |
| S2 untrusted file | the same, plus a SOCKS proxy to 127.0.0.1:9 and TLS and NLA off | | Connects directly; the renderer applies, the debug logging doesn't | `signed in`; never `rendering with EGL/GLES`, `EGL unavailable` or `stats: ` (auto) | |

### V. VNC servers
`protocol = "vnc"` cases, for the VNC server you name (see "VNC servers: asked for apart" above). Xvnc and x11vnc are checked with nobody by `scripts/vnc-smoke.sh`, `scripts/rfb-servers.sh` and `scripts/launcher-smoke.sh`; these are for what other servers do. V2, V4 and V24 share one connection (`vnc-desktop`). V17 to V22, V30 and V32 are one kind of server's each.

| Id | Setup | You do | Pass when | Auto | Requires |
|---|---|---|---|---|---|
| V1 the runner's own VNC case | the Xvnc the runner starts (`test_server`), 1024×768 | | It signs in with the test server's password | `vnc: reached` its address, `the server asks for a password (security type 2)`, `signed in`, `vnc: this session is not encrypted` (auto) | Xvnc installed |
| V2 signed in, whole, at any size | session `vnc-desktop` | Drag an edge, maximize, full screen; move over text, an edge, a link | Whole, sharp, right colours; the title says whether it is encrypted; the desktop follows or is scaled; one pointer, in the server's shapes | `vnc: reached`, `signed in` | |
| V4 keys, clicks and text | session `vnc-desktop` | A line with Shift, AltGr and a dead key, Caps Lock; clicks and the wheel; text each way; the back and forward buttons | Each as here, in your layout | | |
| V24 a video, then a still | session `vnc-desktop` | A video for half a minute while you click and type; minimize; stop it | It keeps up, everything answers; the overlay names the codec and the round trip; the still picture as sharp as on the server | | |
| V8 wrong password | the runner sends a wrong one | | It ends without connecting, with the server's reason | `vnc: the server didn't accept the sign-in`; never `signed in`; exit nonzero (auto) | a server with a password |
| V9 password again | the runner gives a wrong password, then yours | | Refused, asked again, then it connects | `the server didn't accept the sign-in`, `asking again`, `signed in` (auto) | a server with a password |
| V11 encryption required | `vnc security:i:1` | | Encrypted, or not connected | never `vnc: this session is not encrypted` (auto) | |
| V15 another viewer's file | `rustytsc --manager`, no server | Import a `.vnc` file saved by RealVNC Viewer, TightVNC, UltraVNC or TigerVNC; open its editor | A connection with a "VNC" label, the viewer's settings we have, no password, notes on what was left out | | launcher |
| V17 macOS Screen Sharing | 1440×900, `--allow=clipboard` | Super+A, C, V in TextEdit; é and ü | The Mac account signs in; "Not encrypted"; Super is Command; one pointer | `the server asks for a name and a password`, `signed in`, `vnc: this session is not encrypted` | vnc-apple |
| V18 RealVNC Server | `--allow=clipboard` | Accept the key | The key's size and fingerprints show; encrypted: no "Not encrypted" | `the server shows an RSA key of`, `signed in`; never `vnc: this session is not encrypted` | vnc-realvnc |
| V19 TightVNC Server | `vnc quality:i:6`, `--allow=clipboard` | A photo and a text window; Alt+Tab full screen | Sharp text, a soft but whole photo; Windows' size, scaled; shortcuts reach it | `(security type 2)`, `signed in`, `vnc: this session is not encrypted` | vnc-tightvnc |
| V20 UltraVNC Server | `--allow=clipboard` | | Its VNC password, or with MS-Logon a Windows account; "Not encrypted" | `signed in` | vnc-ultravnc |
| V21 GNOME Remote Desktop | `--allow=clipboard` | A line in an editor; Super full screen | GNOME's password signs in; with its TLS no "Not encrypted" | `signed in` | vnc-gnome |
| V22 QEMU or Proxmox console | `vnc allow none:i:1`, `--trust-file` | A line with capitals and symbols; Caps Lock; change the guest's resolution; music, paused and played | Each key the one pressed, in the guest's layout; the picture takes the new size; its sound right, with no noise | `signed in` | vnc-qemu |
| V26 a silent connection is made again | the Xvnc the runner starts, `--test-drop=silent:5` (a socket on which nothing comes any more, put in the connection's place; honoured only under the runner) | | The session notices, says so, and is back by itself, signed in with the password the keyring held for it | `hear nothing more`, `vnc: nothing came from the server for 9 seconds, nor when it was asked`, `reconnecting: attempt 1 of 20`, `with the password held for this session`, `vnc: signed in again`, `reconnected`; never `attempt 2 of`, `asking for the password` (auto) | Xvnc installed |
| V27 reconnect off | the same, with `--set=autoreconnection enabled:i:0` | | The session ends with the reason, no retry | `hear nothing more`, `nothing came from the server for 9 seconds`; never `reconnecting: attempt`; exit nonzero (auto) | Xvnc installed |
| V30 H.264 | `vnc encoding:s:h264`; wayvnc with its GPU features on (`--gpu`) | ☰ › Statistics; a video for half a minute; stop it and scroll text; resize, full screen and back | "Codec" says H.264; the picture keeps up in the right colours; text whole once still; whole again after each size | `signed in`; never `couldn't be decoded` | vnc-wayvnc |
| V32 a QEMU machine's two screens | `vnc allow none:i:1`, `vnc heads:s:5901`, `--trust-file`; QEMU with two outputs (`-device virtio-vga,max_outputs=2`), one tablet, and a `-vnc` for each head, the second on port 5901 (`-vnc :1,head=1`); in the guest, the second screen right of the first | Move over both screens and across; click a small button on the second; drag a window across and back; type in a field on each | One window with both screens side by side; the guest's pointer under ours on both; clicks land; the window follows across, drawn whole; typing is in the window clicked | `signed in`, `vnc: 2 screens of one computer as one desktop` | vnc-qemu |

### Retired cases
On 2026-12-27 the catalogue went from 185 cases in 120 groups, 133 of them needing someone (124 to judge, 9 to type or click), to 90 in 65 groups, 35 of them needing someone. A retired id is never used again, so old results keep their meaning. The smoke scripts still name their checks after these ids.

| Retired | Now checked by |
|---|---|
| A3, A25, A26, A28, A29 | `consent-smoke.sh`: `/prompt`, credentials saved after NLA or the logon notice, used, forgotten, a locked keyring |
| A11, F3 | `clip-smoke.sh`: `--trust-file`, and nothing crossing without `--allow` |
| A13, B4, B6, B7, C1 | `session-smoke.sh`: the bar's Close, full screen and back, no bar, the statistics, `/l`; full screen on a real desktop is in B8 |
| A14 | `rt-server-smoke.sh`: each way a server ends a session; Windows' own logoff is in K1 |
| A15, A24 | D10, on Windows; `reconnect-smoke.sh` for the sound, the clipboard and the drives after it; A30, automatic |
| B2, B9 | D1, on Windows; `display-smoke.sh` and `outputs-smoke.sh` for the sizes and scales, each pixel |
| B3 | B12; `session-smoke.sh` |
| B5, B10, E4, E5 | B8, on your desktop; `input-smoke.sh` for the bar, `shortcut-smoke.sh` for who gets the shortcuts |
| B11, C4, C5, U16 | `outputs-smoke.sh`: a full-screen start on the right output at its size, one monitor over all, one at a time, in the app |
| C6 | C2; `display-smoke.sh` for an output unplugged and made again |
| D3 | D11; `gfx-smoke.sh` |
| D6, D7, G1 | D2; `gfx-smoke.sh` for the frames' pace, `display-smoke.sh` for the hidden pointer, `sound-smoke.sh` for the buffer |
| E2, E3, E6, E7 | E1; `input-smoke.sh` and `display-smoke.sh`; lock keys in a tab are in U14 |
| F2 | `clip-smoke.sh`: 1 MB each way, and the limit |
| F4, F5, F6, I1 | F1; `clip-smoke.sh` for each format, `devices-smoke.sh` for the drives |
| G3 | `sound-smoke.sh`: the 400 ms buffer |
| G4 | D4; `sound-smoke.sh`, where PipeWire is installed |
| G5 | F1's music; `sound-smoke.sh` against a drifting clock |
| K4, K5, K9, K14, K15 | K3 (K14's menus: K2); `rail-smoke.sh` in part |
| K7 | K2 |
| K8, K11, K12 | K6; `rail-smoke.sh` in part |
| K17 | K1; `rail-smoke.sh` for the notification and its timing |
| L4 | `devices-smoke.sh`: a fixed position; Windows' use of one is in G6 |
| L5 | G6 |
| U1, U2, U3, U4, U5, U7, U9, U10, U13, U18, U20, U28 | `launcher-smoke.sh`: the dialog, its questions, the directory, the manager, two tabs, two dialogs |
| U6 | `directory-smoke.sh` for the search, advanced settings and undo; the look is in U8 |
| U11 | `launcher-smoke.sh`; the look is in U8 |
| U12, U26, U29 | `directory-smoke.sh`: export and merge, Trust These Settings…, a password changed elsewhere |
| U15, U17, U19, U27, U30 | U14; `display-smoke.sh`, `clip-smoke.sh`, `shortcut-smoke.sh`, `classic-smoke.sh`, `reconnect-smoke.sh` |
| U23 | `tabs-smoke.sh`: closing the manager with tabs open |
| U24 | `launcher-smoke.sh` and `prefs-smoke.sh` |
| U25 | `consent-smoke.sh` from the command line, `directory-smoke.sh` in the manager |
| V3, V23, V33 | V24; `vnc-smoke.sh`, `rfb-servers.sh` and `compare-vnc.sh --still` |
| V5, V28 | V4; `vnc-smoke.sh` |
| V6, V7 | V2; `vnc-smoke.sh` |
| V10, V12, V13 | `vnc-smoke.sh`: view only, the server's end, all monitors |
| V14 | `launcher-smoke.sh`: a link asks first, a tab, the password in the app |
| V16 | U8 |
| V25 | `vnc-smoke.sh`, and V26 and V27, automatic: a link that goes dead; U14 cuts a real network |
| V29 | the crate's tests, and `qemu-heads.sh` with a real QEMU |
| V31 | V22; `sound-smoke.sh` |

## Procedure for Claude ("full live test")
1. Check usage. A full run is long: 91 cases in 66 groups, about 28 of them needing you, which come first. Offer a subset (`--area`, `--only`) if the run won't fit.
2. Build:
   - `scripts/cargo.sh build -p rustytsc-session -p rustytsc` (the launcher, for the U cases) and `--release -p rustytsc-session` (D5);
   - the system build if it applies (`CARGO_TARGET_DIR=~/.cache/rustytsc/target-system scripts/cargo.sh build -p rustytsc-session --features system`, for H4);
   - `scripts/cargo.sh test -p livetest` (the catalogue still generates).
3. Give the user the command to start the runner in a new Terminal tab, from the repository:

   `bash tests/live/run.sh`

   Tell the user to switch to it and to follow [LIVE-TEST-GROUPS.md](LIVE-TEST-GROUPS.md) (the run order and what to have ready; the runner shows each case's steps, and says when the rest needs nobody). It asks there for the host, gateway, account, password and monitors (only those the chosen cases need); never ask for or handle these in chat.
4. When the user says it's finished:
   - read `docs/live-results/<stamp>.md` (sanitised) and, for failures, `local/livetest/logs/<id>.log` (the case's part of the log) or `logs/session-<group>.log` (the whole connection);
   - summarise passes, failures and skips with their reasons;
   - check the sanitised files hold no host or account (`grep` for what the logs show), then commit and push them;
   - update `docs/STATUS.md` ("Live test <date and time>");
   - offer issues for the failures.
5. Without the remote computer: `--only` with the test-server cases runs them alone (no host or account asked).
6. Interrupted: `bash tests/live/run.sh --resume` continues with the verdicts so far (it asks for the host and credentials again).

A new feature's checks go into a smoke test first; a live case is for what only a live session can show, joined to a case that is there already where it can be. New cases go to `tests/live/cases.toml`, the catalogue above and [LIVE-TEST-GROUPS.md](LIVE-TEST-GROUPS.md), in the same change: into a shared session when its setup fits (a line per case that needs you, its id and title; the `livetest` tests check the guide against the catalogue).
