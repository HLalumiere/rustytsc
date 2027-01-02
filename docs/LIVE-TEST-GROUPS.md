# Live test groups

The whole live test in run order: 66 groups, one connection each. **36 cases need you**, in groups 1 to 24; 8 of those groups are each for one kind of VNC server, or one way to run it, so a run has about 28. The other 55 cases are **automatic**: the runner judges them from the log, those after group 24 with nobody there. What our own test servers can show isn't here: the smoke tests check it ([LIVE-TESTS.md](LIVE-TESTS.md), "Retired cases"). The setup of each group is in [`tests/live/cases.toml`](../tests/live/cases.toml). A unit test fails when this guide and the catalogue disagree on the groups, their order, or which cases need you.

## How a group runs
- The runner prints `=== Group N/66: <name> ===` and connects once. The session's output goes to its log; only the certificate question and sign-in prompts show in the terminal.
- **The test panel**, at the top right of the session window, shows each case's checks, the steps (–) before what to see (→):
  1. go through them, then click **Done** (D5: **Sample CPU**);
  2. the automatic checks show: click **Pass**, **Fail**, **Skip** or **Retry**.
- Ctrl+Alt+Shift+F11 moves the panel to the bottom right, hides it, and brings it back.
- The terminal works too: Enter for Done, `p`, `f`, `s` or `r` for the verdict, then a note (Enter for none).
- *(terminal)* below: no panel; close the session as the steps say, and give the verdict in the terminal.
- **Retry** repeats the case, reconnecting if the session had ended.
- A session that ends too soon fails that case's "session still open" check; the runner reconnects for the rest.
- Groups marked *On the test server* connect to FreeRDP's Sample server, which the runner starts on 127.0.0.1:33890: any account signs in and its certificate is accepted ahead (except where a case asks about it). The runner answers the session's terminal questions where a case says so. A run of only these cases asks for no computer or account: `bash tests/live/run.sh --only …`.
- A case this machine can't do is skipped with the reason (D8 on WSLg, C2 with one monitor).
- After the last case that needs you the runner says so: leave it running, the screen unlocked.

## Have ready
- For groups 14, 16 to 23 and 35 to 37, a VNC server: its address, what it is (the runner lists the kinds), and its user name and password. Groups 16 to 23 run only on their own kind of server; with no VNC server, Enter at the runner's question skips them all.
- Nothing for the test-server groups: the runner builds the server the first time (`scripts/test-server.sh --build-only`, a few minutes).
- The launcher, for groups 11, 13, 15, 24, 62 and 63: `bash scripts/cargo.sh build -p rustytsc`. For D5, `bash scripts/cargo.sh build --release -p rustytsc-session`.
- rustytsc's desktop entry, for B8's icon and U8's links and files, and on GNOME for every full-screen case (without it GNOME asks about shortcuts for every window): `bash scripts/install-desktop.sh --user`; on WSL `sudo bash scripts/install-desktop.sh`, then `wsl --shutdown` once.
- For J1, a local printer: on WSL, `sudo apt-get install cups printer-driver-cups-pdf` (a `PDF` printer writing to `~/PDF`).
- For D2, D8 and D10, a GPU that decodes H.264 (NVDEC or VA-API).
- For L1 a camera; for L3 a USB device your user can write to (on WSL through usbipd-win; see LIVE-TESTS.md, section L).
- On the remote: a YouTube video with sound, music for 10 minutes, Word with a formatted table, two files in Explorer.
- Locally: a picture and a file to copy, and a file manager or `wl-copy` and `wl-paste`.

# The groups that need you

## 1. `windowed-desktop`: Windows in a 1600×900 window
- Setup: a 1600×900 window with the statistics open; the clipboard, drives, printers, the microphone, cameras and location allowed; the file also has odd lines.
- Automatic: A1, H5 (fails if UDP 3389 doesn't get through), I2, and D8, from the video you play for D2.
- Needs you, in order:
  1. **D2** A video with sound: smooth, in step, on the GPU
  2. **D1** Windows' desktop draws right and follows the window
  3. **E1** Keyboard, mouse and pointer in Windows; repeat the layout check below the E1 row in LIVE-TESTS.md with a saved desktop and RemoteApp connection.
  4. **F1** Copy, paste and files with Windows' programs, music playing
  5. **J1** Print to a local printer
  6. **G6** The microphone and this computer's place, in Windows
  7. **L1** The camera, in Windows

## 2. `failures-under-video`: a failing decoder, then a cut connection
- Setup: a 1600×900 window, the statistics open; `--test-decoder-fail` has the GPU's decoder fail once, some seconds into a video, and `--test-drop=tcp:120` cuts the connection two minutes in. Needs a GPU that decodes H.264.
- Needs you: **D10** A video through a failing decoder, then a cut connection

## 3. `software-decoding`: H.264 on the CPU, with sharper colour
- Setup: a 1600×900 window, the statistics open; `--decoder=software`, AVC444 off, "Sharper colour in H.264 video" on.
- Needs you: **D11** H.264 decoded on the CPU, with sharper colour

## 4. `cpu-drawing`: CPU drawing, FreeRDP's audio, TCP only
- Setup: `--renderer=shm`, `--audio-backend=freerdp`, `--tcp-only`, the statistics open.
- Needs you: **D4** Without a GPU: CPU drawing, FreeRDP's own audio, TCP only

## 5. `classic-drawing`: the graphics pipeline off
- Setup: a 1600×900 window, `--set=rustytsc graphics pipeline:i:0`.
- Needs you: **D9** Classic drawing, without the graphics pipeline

## 6. `scaled-desktop`: a fixed 800×600 desktop scaled to the window
- Setup: an 800×600 desktop, smart sizing on, dynamic resolution off.
- Needs you: **B12** A small desktop scaled to the window: larger, and smaller

## 7. `video-cpu-use`: CPU use with a full-screen video
- Setup: the release build, a 1600×900 window. The runner samples the CPU for 15 s.
- Needs you: **D5** CPU use with fullscreen video

## 8. `multi-monitor`: full screen on the chosen monitors
- Setup: the monitors you chose (two or more).
- Needs you: **C2** Full screen on several monitors, one of them unplugged

## 9. `remoteapp-notepad`: RemoteApp, Notepad in windows of its own
- Setup: `--app=notepad`, with its window log; the connection is cut once, 60 s in, for K13. Judged in the terminal (no test panel in RemoteApp).
- Automatic: K10.
- Needs you, in order:
  1. **K13** A maximized RemoteApp window through a reconnect *(terminal)*
  2. **K2** Menus: at once, whole, and past the window's edge *(terminal)*
  3. **K3** Moving, resizing, maximizing and tiling, at any scale *(terminal)*
  4. **K6** A dialog, a second window, the focus and the icon *(terminal)*
  5. **K1** Windows' own screens are told of, and closing the last window logs off *(terminal)*

## 10. `one-usb-device`: one USB device by its ID
- Setup: the first suitable USB device here, `--allow=usb`. Needs write access to it (a udev rule).
- Needs you: **L3** One USB device by its ID

## 11. `tabs`: the app on Windows
- Setup: `rustytsc --manager`, the case's file imported into a throwaway directory; the clipboard allowed, shortcuts to the remote.
- You turn this computer's network off for 20 seconds near its end.
- Needs you: **U14** The app on Windows: a tab, a window, and the network cut

## 12. `test-server-window`: your desktop's part of the session window
- On the test server: no remote computer or account needed.
- Setup: a 1600×900 window with a grey desktop; the bar unpinned, shortcuts to the remote in full screen.
- Automatic: H2, G8, A10.
- Needs you: **B8** The window on your desktop: decorations, icon, full screen, bar and shortcuts

## 13. `app-look`: the app's look, and what your desktop opens with it
- No server: nothing connects. Setup: `rustytsc`, with a throwaway directory.
- Needs you: **U8** The app's look, and links and files opened from your desktop

## 14. `vnc-desktop`: a VNC desktop in a window
- Your VNC server. Setup: a 1280×800 window, the clipboard allowed, the statistics open.
- Needs you, in order:
  1. **V2** A VNC server's desktop: signed in, whole, at any size
  2. **V4** Keys, clicks and copied text on a VNC server
  3. **V24** A video on a VNC server: it keeps up, and what stands still is exact

## 15. `vnc-viewer-file`: another viewer's .vnc file
- No server: nothing connects. Setup: `rustytsc --manager`, a throwaway directory. Needs a file saved by RealVNC, TightVNC, UltraVNC or TigerVNC's viewer.
- Needs you: **V15** Another viewer's .vnc file, imported

## 16. `vnc-macos`: macOS Screen Sharing
- Only when the VNC server is macOS Screen Sharing (`apple`): sign in with the Mac's account.
- Needs you: **V17** macOS Screen Sharing: the Mac's account signs in

## 17. `vnc-realvnc`: RealVNC Server
- Only when the VNC server is RealVNC Server (`realvnc`), with its encryption on.
- Needs you: **V18** RealVNC Server: its key is shown, and the session is encrypted

## 18. `vnc-tightvnc`: TightVNC Server
- Only when the VNC server is TightVNC Server (`tightvnc`). Setup: `vnc quality:i:6`.
- Needs you: **V19** TightVNC Server on Windows: its password, its picture

## 19. `vnc-ultravnc`: UltraVNC Server
- Only when the VNC server is UltraVNC Server (`ultravnc`).
- Needs you: **V20** UltraVNC Server: a VNC password, or a Windows account

## 20. `vnc-gnome`: GNOME Remote Desktop
- Only when the VNC server is GNOME Remote Desktop's (`gnome`).
- Needs you: **V21** GNOME Remote Desktop over VNC

## 21. `vnc-h264`: H.264 from a server that has it
- Only when the VNC server is wayvnc, or another built on neatvnc (`wayvnc`), with its GPU features on. Setup: `vnc encoding:s:h264`, `--debug=vnc`.
- Without anyone, against our own test server: scripts/vnc-smoke.sh: a film in H.264, held against the colours its planes mean.
- Needs you: **V30** H.264 from a server that has it

## 22. `vnc-qemu`: a QEMU or Proxmox console
- Only when the VNC server is QEMU's display (`qemu`). Setup: `vnc allow none`, `--trust-file`, the statistics open. A sound card for the guest and an audio backend for its display (`-audiodev`, and `audiodev=ID` in `-vnc`) for the last check.
- Needs you: **V22** A QEMU or Proxmox console: keys, sizes and sound

## 23. `vnc-qemu-heads`: a QEMU machine's two screens
- Only when the VNC server is QEMU's display, with two screens: `-device virtio-vga,max_outputs=2`, one tablet, the first head on the address you gave, the second on port 5901 (`-vnc :1,head=1`). In the guest, the second screen right of the first, their tops level.
- Without anyone, in part: scripts/qemu-heads.sh: a real QEMU and a guest that is one program.
- Needs you: **V32** A QEMU machine's two screens as one desktop

## 24. `remoteapp-shared`: two programs in one session
- The app's manager with a throwaway directory: Notepad's entry, and a copy of it for Paint.
- Needs you: **K18** Two programs in one RemoteApp session, then a connection of its own
- By hand, not in the runner: **K19** Reconnect to the same session, then to a new one with each RemoteApp restore setting (use a disposable account).
- Without anyone, in part: scripts/rail-smoke.sh.

# The automatic groups

## 25. `wrong-password`: a wrong password, then the right one
- Automatic: the runner gives a wrong password, then yours.
- Without anyone, in part: scripts/rt-server-smoke.sh: a refusal, then the sign-in; three wrong ones end it.

## 26. `admin-console`: /admin
- Automatic.
- Without anyone, in part: scripts/rt-server-smoke.sh: our own test server sees the console session asked for.

## 27. `restricted-admin`: /restrictedAdmin
- Automatic.
- Without anyone, in part: scripts/rt-server-smoke.sh: signs in with no password sent; refused, exit 1.

## 28. `remote-guard`: /remoteGuard
- Automatic.
- Without anyone, in part: scripts/rt-server-smoke.sh: no password asked for or sent; with no Kerberos it gives up.

## 29. `udp-tunnel-break`: auto-reconnect after the UDP tunnel breaks
- Automatic. Cuts the UDP tunnel 20 s in; needs UDP 3389 to the host, as H5.

## 30. `rd-gateway`: through the RD Gateway
- Automatic. Needs a gateway entered at the start.
- Without anyone, in part: scripts/gateway-smoke.sh: a stand-in gateway that passes the connection on.

## 31. `rd-gateway-wrong-password`: a wrong password at the RD Gateway
- Automatic: the runner gives a wrong password, then yours. Skipped without a gateway.
- Without anyone, in part: scripts/gateway-smoke.sh: the refusal, asked again, the right one; a saved password refused.

## 32. `monitor-subset`: selectedmonitors with some of the monitors
- Automatic. Needs three monitors.
- Without anyone, in part: scripts/outputs-smoke.sh: two of three sway outputs.

## 33. `system-freerdp`: built against the system's FreeRDP
- Automatic. Needs the system build.
- Without anyone, in part: scripts/gfx-smoke.sh (not on CI): H4's ldd and A1's and D1's checks with the system build, on our own test server.

## 34. `remoteapp-not-started`: a program that isn't there
- Setup: `--app=||rustytsc-no-such-program`, `--debug=rail`.
- Automatic: the session ends by itself, and its message names the program and the reason.
- Without anyone, in part: scripts/rail-smoke.sh.

## 35. `vnc-wrong-password`: a wrong VNC password
- On the VNC server you named, which must ask for a password.
- Automatic: the runner sends a wrong password, and the session ends with the server's reason.

## 36. `vnc-password-again`: a wrong VNC password, then the right one
- Automatic: the runner gives a wrong password, then yours.
- Without anyone, in part: scripts/vnc-smoke.sh: typed on a terminal, against Xvnc.

## 37. `vnc-encryption-required`: encryption required
- Setup: `vnc security:i:1`.
- Automatic: it connects encrypted or not at all, as the server can.

## 38. `fixed-size-utf8-file`: UTF-8 file, fixed 1280×720 desktop, address from /v:
- On the test server: no remote computer or account needed.
- Setup: a UTF-8 file naming `unreachable.invalid`, `/v:` giving the test server; a fixed 1280×720 desktop.
- Automatic: A4, H1, B1.

## 39. `untrusted-audio`: untrusted file, audio and microphone off
- On the test server: no remote computer or account needed.
- Setup: every redirection asked for, audio off; no `--allow`.
- Automatic: G7, G2, A9.
- Without anyone, in part: scripts/devices-smoke.sh: A9's server half, no device reaches our own test server.

## 40. `public-computer`: /public
- On the test server: no remote computer or account needed.
- Setup: `/public`.
- Automatic: A5, A27. The runner says yes once to the certificate question (it offers no "always") and types an account.

## 41. `reconnect-off-in-file`: auto-reconnect turned off
- On the test server: no remote computer or account needed.
- Automatic. `autoreconnection enabled:i:0`, then the connection is cut.

## 42. `consent-no`: an untrusted file, and you say no
- On the test server: no remote computer or account needed.
- Automatic; the runner answers in the session's terminal: none at "Allow which?", then `n`.

## 43. `consent-allow-clipboard`: an untrusted file, the clipboard allowed
- On the test server: no remote computer or account needed.
- Automatic; the runner answers in the session's terminal: `1`, `y`, then no at "Don't ask again".

## 44. `check-only`: --check
- On the test server: no remote computer or account needed.
- Automatic. No session opens.

## 45. `set-overrides-file`: --set turns auto-reconnect off
- On the test server: no remote computer or account needed.
- Automatic. As group `reconnect-off-in-file`, from `--set`.

## 46. `version`: --version
- Automatic. No session opens.

## 47. `title-and-stats`: --title and --stats
- On the test server: no remote computer or account needed.
- Setup: a 1600×900 window, a title of our own, the statistics open.
- Automatic: the statistics' lines in the log. scripts/session-smoke.sh checks the title and the overlay on screen.

## 48. `auto-reconnect-test-server`: the connection cut, the session comes back
- On the test server: no remote computer or account needed.
- Automatic. The runner cuts the connection 10 s in.

## 49. `consent-alternate-address`: the consent question names the alternate address
- On the test server: no remote computer or account needed.
- Automatic; the file's alternate address is the test server; the runner answers none, then `n`.

## 50. `check-alternate-address`: --check names the alternate address
- On the test server: no remote computer or account needed.
- Automatic. No session opens.

## 51. `consent-remember`: allow the clipboard and don't ask again
- On the test server: no remote computer or account needed.
- Automatic; the runner answers `1`, `y`, then `y` at "Don't ask again". The answer is kept in a settings folder of these three groups' own (`local/livetest/config/consent-kdc`, emptied each run), never in yours.

## 52. `consent-remembered`: the same file again, no question
- On the test server: no remote computer or account needed.
- Automatic; after group 51 (picked alone, the runner adds it). Nothing to answer.

## 53. `consent-kdc-proxy`: the same file with a KDC proxy, asked again
- On the test server: no remote computer or account needed.
- Automatic; after group 51. The runner answers none, then `n`.

## 54. `hostile-file`: hostile values in the file
- On the test server: no remote computer or account needed.
- Automatic.

## 55. `signed-file`: a signed file
- On the test server: no remote computer or account needed.
- Automatic. The runner signs the file with a throwaway certificate.

## 56. `tampered-signed-file`: a signed file changed after signing
- On the test server: no remote computer or account needed.
- Automatic. Refused before connecting.

## 57. `tcp-only`: --tcp-only declines the UDP tunnel
- On the test server: no remote computer or account needed.
- Automatic. The Sample server asks for UDP; the session mustn't even try.

## 58. `drive-names`: a drive's name can't be a drive itself
- On the test server: no remote computer or account needed.
- Automatic. `*(/tmp)`, `/tmp(*)`, `%(/tmp)`, `DynamicDrives(/tmp)` and `work(/tmp)`, drives allowed.

## 59. `usb-keeps-cameras-local`: with cameras shared, USB keeps them local
- On the test server: no remote computer or account needed.
- Automatic. Every camera and USB device asked for and allowed; checks what stays local.

## 60. `file-session-options`: a file you wrote sets the session's own options
- On the test server: no remote computer or account needed.
- Automatic. `--trust-file` with rustytsc's own keys: the CPU renderer and logged statistics.

## 61. `file-untrusted-options`: an untrusted file can't set a proxy, protocols or logging
- On the test server: no remote computer or account needed.
- Automatic. The same keys plus a proxy to nowhere and TLS and NLA off, from an untrusted file.

## 62. `app-dies`: the app dies, its session carries on
- On the test server: no remote computer or account needed.
- Automatic. The runner kills the app once the connection shows in its window, then ends the session left.

## 63. `session-crashes`: a session crashes, the app carries on
- On the test server: no remote computer or account needed.
- Automatic. The runner kills the session; the app shows its error, and the runner closes it.

## 64. `vnc-test-server`: the runner's own VNC case, on an Xvnc it starts
- On the test server: TigerVNC's Xvnc, which the runner starts on 127.0.0.1:5975. No VNC server or account needed; skipped where TigerVNC isn't installed.
- Automatic.
- Without anyone: scripts/live-smoke.sh runs it.

## 65. `vnc-reconnect`: a VNC connection that goes silent, and comes back
- On the test server: the runner's own Xvnc. Setup: `--debug=vnc`, `--test-drop=silent:5` (five seconds in, nothing comes from the server any more).
- Automatic: the session gives the connection up after nine seconds of nothing, and is back at the first attempt.
- Without anyone: scripts/live-smoke.sh runs it.

## 66. `vnc-reconnect-off`: reconnecting turned off for a VNC connection
- On the test server: the runner's own Xvnc. Setup: as above, with `--set=autoreconnection enabled:i:0`.
- Automatic: the session ends with the reason, and nothing is tried again.
- Without anyone: scripts/live-smoke.sh runs it.
