# Live test suite (plan)

A repeatable full live test of everything rustytsc supports, against a real Windows host. When you ask for "a full live test", Claude:
1. builds the client;
2. generates one `.rdp` file per test case from your own file;
3. starts a runner in a Terminal tab.

The runner asks once for your credentials, then launches the cases one after the other. For each case it shows what to do and what counts as a pass, checks the session log automatically where it can, and asks you to approve each case (pass, fail, skip, with an optional note). At the end Claude reads the results and reports, then files issues for failures if you want.

Status: **plan only**. Nothing below is built yet.

## Design

### Pieces
| Piece | Where | What |
|---|---|---|
| Test catalogue | `tests/live/cases.toml` (in the repo) | One entry per case: id, title, area, `.rdp` key overrides, extra switches, environment, your steps, pass criteria, automatic log checks, and where it applies (WSLg or bare metal only) |
| Generator | `tests/live/gen.sh <base.rdp>` | Reads your base file and writes `local/livetest/<id>.rdp` for every case, applying its overrides. Generated files stay in `local/` (ignored), because they carry your host and username |
| Runner | `tests/live/run.sh [all \| area \| ids…]` | Interactive, in a Terminal tab: credentials once, then each case in turn |
| Results | `local/livetest/results-<date>.md` and `.json` | Per case: automatic checks, your verdict and note, duration, and the log file |

The base file is your `dev-hlalumiere.rdp`. Its address, gateway, username and domain carry into every case, and each case overrides only what it tests. The generator writes UTF-16LE with a BOM and CRLF (mstsc's format). A few cases write UTF-8, or a deliberately odd file, to exercise the parser.

### Credentials: typed once, never seen by Claude
- **The runner asks:** it prompts in the Terminal tab (`read -s` for the password) and keeps the answers in shell variables for the run only. Nothing is written to disk or to the log.
- **How each session gets them:** a new test-only switch, `RUSTYTSC_CREDENTIALS_FD=3`. When it's set, the session's first authentication request reads `DOMAIN\user` and the password from that file descriptor instead of `/dev/tty`. Later requests, such as a wrong password, fall back to the normal terminal prompt.
- **How the runner passes them:** it feeds the descriptor through a pipe from a shell builtin (`3< <(printf '%s\n%s\n' "$user" "$pass")`), so they never appear in a command line, the environment or a temporary file.
- **Claude only starts the runner** and reads the results file. The credentials travel only inside the runner's shell and the session process, which the existing credential handling then zeroizes.
- **Certificate:** the first case asks the usual certificate question. Answer `a` (always) once and later cases connect without asking.

### Each case, as the runner runs it
1. **Show the case:** its title, what you'll do, and the pass criteria.
2. **Launch it:** `rustytsc-session local/livetest/<id>.rdp <switches>`, with the case's environment, output captured to `local/livetest/logs/<id>.log`.
3. **You test, then close the session:** the bar's close button, the window's close, or Ctrl+C in the tab. A case can also end itself (a server disconnect, an expected failure).
4. **Automatic checks** on the log:
   - required lines, e.g. `graphics: GPU pipeline`;
   - forbidden lines, e.g. `panicked`, `ERROR` outside an allow-list, `switching to shm`;
   - the exit status.
5. **Your verdict:** `[p]ass / [f]ail / [s]kip / [r]etry`, plus a one-line note. A failed automatic check is shown before you answer.
6. **Results** are written, then the next case starts.

You can stop and resume (`run.sh --resume`), or rerun the failures only (`run.sh --failed`).

### What Claude does on "full live test"
1. Check usage. A full run is long: around 40 cases at 1 to 3 minutes each, so about an hour of your time. Claude can offer a subset by area.
2. Build: debug, plus release for the performance cases.
3. `gen.sh dev-hlalumiere.rdp`.
4. Start `run.sh all` in a new Terminal tab and tell you to switch to it.
5. When it finishes:
   - read `results-<date>.md`;
   - summarise passes and failures, with log excerpts for the failures;
   - update `docs/STATUS.md` ("Live test <date>") and the dashboard;
   - offer to open issues for the failures.

## Test catalogue

"Auto" lists log checks. Every case also requires: no panic, no `ERROR` outside its allow-list, and a clean exit.

On WSLg some features can't work. Those cases pass when the client says why and falls back cleanly, and they are marked "bare metal" for the real check.

### A. Connection and sign-in
| Id | Setup | You do | Pass when | Auto |
|---|---|---|---|---|
| A1 basic | base file, windowed `/w:1600 /h:900` | Sign in (credentials from the runner); answer `a` at the certificate prompt | Desktop shows, title is "host - Remote Desktop Connection", bar absent (windowed) | `rendering with EGL/GLES`, `graphics: GPU pipeline` |
| A2 wrong password | runner sends a wrong password first | Type the right one at the retry prompt | A second prompt appears, then the session connects; three bad tries end with a clear message | `logon` error line, then connect |
| A3 `/prompt` | `/prompt` | Sign in | It asks for credentials even when the file has a username | |
| A4 `/v:` override | file address replaced by `/v:host` | | Connects to the `/v:` host | `connecting to <host>` |
| A5 `/public` | `/public` | Answer the certificate prompt | No "always" option; nothing is saved to the known-hosts store | |
| A6 `/admin` | `/admin` | | Connects to the console session (or the server refuses clearly) | |
| A7 restricted admin / Remote Guard | `/restrictedAdmin`, then `/remoteGuard` | | Connects, or fails with the server's reason (host policy); no crash | |
| A8 untrusted file | file adds `drivestoredirect:s:*`, `redirectprinters:i:1` | | The trust summary lists them; "redirections from this file are off"; none reaches the server | `Requests access to:` |
| A9 `/allow:` and `--trust-file` | `/allow:clipboard`, then `--trust-file` | | `/allow` keeps only the clipboard; `--trust-file` applies the file as written | `allowed from this file` |
| A10 disconnect | | Close with the bar's × | Exits at once with status 0, no error | exit 0 |
| A11 server ends session | | Sign out on the remote (Start → Sign out) | Exits with the server's reason, readable | exit ≠ 0 with reason |

### B. Display and window
| Id | Setup | You do | Pass when | Auto |
|---|---|---|---|---|
| B1 file size | `desktopwidth:i:1280`, `desktopheight:i:720`, `screen mode id:i:1` | | Window and desktop are 1280×720 | overlay Desktop line (you read it) |
| B2 dynamic resolution | `dynamic resolution:i:1`, `smart sizing:i:0` | Resize, maximise, restore | The remote desktop follows the window each time (no stretching after about 0.3 s) | |
| B3 smart sizing | `smart sizing:i:1` | Resize the window | The desktop scales, smooth and not blocky; the remote size doesn't change | |
| B4 fullscreen | `screen mode id:i:2` | Ctrl+Alt+Enter twice | Fullscreen, then a window with decorations reachable, then fullscreen again; desktop never black | |
| B5 connection bar | fullscreen, `displayconnectionbar:i:1`, `pinconnectionbar:i:0` | Wait, hover the top edge, drag the bar, use the pin, minimise, restore and close buttons | Hides after 1.5 s with a slide; reveals on hover; drags sideways; every button works; shows "user @ host" | |
| B6 bar off | `displayconnectionbar:i:0` | | No bar in fullscreen | |
| B7 overlay | | Ctrl+Alt+F12 | Every line filled (renderer, codec, decode, frames, updates, bitrate, network, desktop, window); hides again | |
| B8 decorations | windowed | Move, resize from edges, use the title-bar buttons and menu | All work; title correct | |

### C. Multi-monitor (needs 2+ monitors)
| Id | Setup | You do | Pass when | Auto |
|---|---|---|---|---|
| C1 `/l` | `/l` (no connection) | | Lists each monitor with its id, size, position and scale | exit 0 |
| C2 multimon | `use multimon:i:1`, fullscreen | Drag a window across monitors | One fullscreen window per monitor, a remote taskbar on each, seamless drag | `multi-monitor across N monitors` |
| C3 selectedmonitors | `selectedmonitors:s:<subset>` | | Only those monitors are used | |
| C4 span | `span monitors:i:1` | | One remote monitor stretched over all; one taskbar | `spanning across` |
| C5 windowed multimon | C2, then Ctrl+Alt+Enter, Ctrl+Alt+PgUp/PgDn | | The window shows one remote monitor; PgUp/PgDn switch, and the title says which; back to fullscreen restores all | |
| C6 hotplug | C2 | Disconnect, then re-add a monitor in Windows display settings | The layout follows: windows drop and come back, the remote desktop resizes | `monitors changed:` |

### D. Graphics and video
| Id | Setup | You do | Pass when | Auto |
|---|---|---|---|---|
| D1 desktop codecs | base | Use the desktop normally: menus, text, dragging, scrolling | Correct, no garbage or stale regions (Progressive, Planar, ClearCodec, cache, copies) | `graphics: GPU pipeline` |
| D2 AVC444 video | base; host has the AVC444 policy | Play YouTube fullscreen on the remote for 30 s | Smooth, correct colours; overlay Codec "H.264 AVC444v2", Decode "GPU (NVDEC/CUDA)" | no `failed; decoding in software` |
| D3 software decode | `RUSTYTSC_DECODER=software` | Same video | Same picture; overlay Decode "software" | |
| D4 shm fallback | `RUSTYTSC_RENDERER=shm` | Desktop and video | Everything still correct (FreeRDP GDI path); overlay Renderer "shm" | no `graphics: GPU pipeline` |
| D5 performance | release build, D2 setup | Runner samples CPU for 15 s (`local/cpu.sh`) | ≤ 15% of one core on this machine (baseline 11.5%) | numeric, shown before your verdict |
| D6 frame pacing | D2 | Minimise for 5 s, restore | Catches up at once; overlay Frames near 0 | |
| D7 hidden cursor | D2 | Stay idle until YouTube hides its UI | Cursor vanishes, no black square | |

### E. Input
| Id | Setup | You do | Pass when | Auto |
|---|---|---|---|---|
| E1 keyboard | base | Type in Notepad: letters, symbols, AltGr characters, dead keys, arrows, function keys | The server's layout produces the right characters; nothing sticks after switching focus | |
| E2 lock keys | | Toggle Caps, Num and Scroll Lock locally, then click into the window | Remote lock state matches | |
| E3 mouse | | Left, right and middle click; vertical and horizontal wheel; back and forward buttons | All work in the remote (Explorer back and forward too) | |
| E4 shortcuts local | `keyboardhook:i:0` | Alt+Tab | Goes to the local desktop | |
| E5 shortcuts remote | `keyboardhook:i:1`, then `:2` in fullscreen | Alt+Tab, the Windows key | Bare metal: they reach the remote. WSLg: "can't pass shortcuts…" is shown, and they stay local | `this compositor can't` on WSLg |
| E6 relative mouse | | Ctrl+Alt+M, move, click, Ctrl+Alt+M | Bare metal: pointer locked, the remote moves by deltas, local cursor hidden, released again. WSLg: "the compositor didn't lock the pointer" | WSLg message |

### F. Clipboard
| Id | Setup | You do | Pass when | Auto |
|---|---|---|---|---|
| F1 text both ways | `/allow:clipboard` | Copy local text to remote Notepad, and remote text to a local editor | Both arrive exactly (non-ASCII and emoji too) | |
| F2 large text | | Copy about 1 MB of text each way | Arrives or is refused cleanly at the size limit; no hang | |
| F3 clipboard off | the file without `/allow:clipboard` | Try to copy both ways | Nothing crosses | |

### G. Audio
| Id | Setup | You do | Pass when | Auto |
|---|---|---|---|---|
| G1 playback | `audiomode:i:0` | Play sound on the remote | Audio plays (crackle is the known issue #1: note it, don't fail on it until M4) | `Loaded pulse backend` |
| G2 audio off | `audiomode:i:2` | | No sound; no audio channel | no `rdpsnd` |

### H. Files and robustness
| Id | Setup | You do | Pass when | Auto |
|---|---|---|---|---|
| H1 UTF-8 file | base saved as UTF-8 without a BOM | | Same as A1 | |
| H2 unknown keys | base plus unknown and odd keys, and a duplicate key | | Connects; unknown keys ignored | |
| H3 hostile values | absurd sizes (`desktopwidth:i:99999`), negative and garbage values | | Clamped or rejected with a message; never a crash | |
| H4 system FreeRDP | the `--features system` build | Short desktop use | Same as A1 and D1, and the log shows the system library | |

Bare-metal-only checks (HiDPI and fractional scale, zero-copy from issue #2, relative mouse, shortcut capture, reliable UDP from issue #4) are cases tagged `bare-metal`. The runner skips them on WSL unless asked.

## Build steps (once approved)
1. **Credentials switch:** add `RUSTYTSC_CREDENTIALS_FD` to `crates/session/src/prompt.rs` and the bridge's `authenticate`. Read once from the descriptor; zeroize as today; unit test with a pipe.
2. **Catalogue and generator:** `tests/live/cases.toml` and `tests/live/gen.sh`.
   - The generator could be a small Rust binary (`crates/livetest`) that uses `rdpfile` to write correct UTF-16LE files and parses the TOML. Bash for the runner loop.
   - Unit test: every case generates a file that `rdpfile` parses back with its overrides.
3. **Runner:** `tests/live/run.sh`: the prompts, launching, log capture, automatic checks, verdicts, results, `--resume` and `--failed`.
4. **Claude's procedure:** a short section in `docs/LIVE-TESTS.md`, plus a note in my project memory, so "full live test" always runs the same way.
5. **Dry run** with a few cases (A1, D2, F1), then the full run.

## Open questions
- **Order:** keep the multi-monitor cases (which need monitor changes) and the bare-metal cases opt-in by default?
- **Verdicts:** should a case whose automatic checks fail be marked fail without asking you? Proposal: still ask, and show the failure first.
- **Results:** keep them only in `local/`, or also commit a sanitised summary (no host, no user) to `docs/` after each full run?
