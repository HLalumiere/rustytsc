# Live test groups

The full live test in run order: 26 groups, one connection each. Each group's setup is in [`tests/live/cases.toml`](../tests/live/cases.toml), and [LIVE-TESTS.md](LIVE-TESTS.md) has the design and the catalogue by area. A unit test fails when this guide and the catalogue disagree on the groups, their order or their cases.

## How a group runs
- The runner prints `=== Group N/26: <id> ... ===` and connects once.
- For each case it prints **Do** and **Pass**. Do the steps in the session, then come back to the runner's terminal:
  - **not the last case:** press Enter (the session stays open), read the automatic checks, give the verdict: `p`, `f`, `s` or `r`;
  - **the last case** (marked in the runner): close the session as its steps say; the verdict comes after it ends.
- `r` (retry) repeats the case in the same session, or reconnects if it had ended. If a session ends before its last case, that case gets a failed "session still open" check and the runner reconnects for the rest.
- A case this machine can't do is skipped with the reason without connecting. A group whose cases are all skipped doesn't connect at all.
- Groups that skip on WSLg: some cases in 1 (B9, D8, E6), 11 (gateway, if none entered), 12 (E5), 18 and 19 (one monitor), 23 (release build), 25 (system FreeRDP) and 26 (not built).

**Have ready before you start:** on the remote, a YouTube video, music (for 10 minutes), Word with a formatted table, and two files in Explorer; locally, a PNG, about 1 MB of text, and a file manager or a terminal for `wl-copy` and `wl-paste`.

## 1. `main`: windowed, clipboard, drives and microphone allowed
Setup: 1600×900 window, `/allow:clipboard,drives,microphone`; the file also asks for a printer and the drives `*;C:\;/tmp;/no/such/folder`, and has odd lines; clipboard debug log on. 27 cases; about 40 minutes with G5's 10 minutes of music.
1. **A1** Answer `a` at the certificate question. ✔ Desktop; title "<host> - Remote Desktop Connection"; no bar.
2. **B8** Move, resize from edges and corners, minimize, maximize, window menu; restore. ✔ All work.
3. **B7** Ctrl+Alt+F12, move a remote window, Ctrl+Alt+F12. ✔ Every overlay line filled and updating; it hides.
4. **B9** On a fractionally scaled monitor, windowed then fullscreen. ✔ Sharp 1:1, remote scale matches. *(Skips on WSLg.)*
5. **H2** Nothing to do. ✔ Connected despite the odd lines.
6. **D1** Start menu, context menus, tooltips, drag windows, scroll, type. ✔ No garbage, black or stale areas.
7. **E1** In Notepad: letters, digits, symbols, AltGr, dead keys, arrows, Home/End, F-keys; click out and back. ✔ Right characters; nothing sticks.
8. **E2** Outside the window toggle Caps and Num Lock; click in and type. ✔ Remote lock state matches.
9. **E3** Left, right, middle click; wheel both ways; horizontal wheel; back and forward in Explorer. ✔ All work.
10. **E6** Ctrl+Alt+M, move, click, Ctrl+Alt+M. ✔ Pointer locks, remote moves by deltas, released. *(Skips on WSLg.)*
11. **F1** Local text with accents and an emoji into remote Notepad; remote text into a local editor. ✔ Exact both ways.
12. **F2** About 1 MB of text each way. ✔ Arrives, or is refused cleanly; no hang.
13. **F4** Remote image (Win+Shift+S) → `wl-paste -t image/png > /tmp/r.png`; local PNG (`wl-copy -t image/png < x.png`) → remote Paint. ✔ Whole, right colours and orientation.
14. **F5** Word table → LibreOffice (or `wl-paste -t text/rtf`); `wl-copy -t text/html '<b>bold</b> <i>italic</i>'` → remote Word. ✔ Formatting survives (remote HTML only if the host policy allows it).
15. **F6** Two files from remote Explorer → local file manager (or `wl-paste -t text/uri-list` + `cp`); a local file (`wl-copy -t text/uri-list file:///etc/hostname`) → remote desktop. ✔ Whole, with their names.
16. **A10** Remote Settings, Printers & scanners. ✔ No redirected printer.
17. **I1** This PC: open the home drive, copy a file onto it. ✔ Home and removable media (on WSL the /mnt drives), never `/`; the file is in your Linux home.
18. **I2** This PC: open the tmp drive. ✔ It shows `/tmp`; the missing folder didn't stop the connection.
19. **G8** Play sound. ✔ You hear it (no audio key in the file).
20. **G1** Video with sound; overlay. ✔ No crackle, in step; Audio line near 150 ms, 0 underruns.
21. **D2** YouTube fullscreen on the remote for 30 s; overlay. ✔ Smooth; Codec H.264 AVC444v2, Decode on the GPU.
22. **D6** Video playing, overlay open: minimize 5 s, restore. ✔ Catches up at once; Frames near 0.
23. **D7** Keep still until YouTube hides its controls. ✔ The cursor disappears, no black square.
24. **D8** *(Not built yet: skipped.)*
25. **G6** Remote Sound settings, Input (or Voice Recorder); speak. ✔ Remote Audio microphone, level moves.
26. **G5** Music for 10 minutes, overlay open. ✔ No skips; 0 underruns; buffer near 150 ms; drift within ±0.5%.
27. **A14** *(last)* Start → your account → Sign out. ✔ The client exits with a readable reason.

## 2. `A2`: wrong password, then the right one
The runner sends a wrong password. At the new prompt type your username and password. ✔ A second prompt, then it connects. Close.

## 3. `A3`: /prompt with another user in the file
Type your username and password at the prompts. ✔ It asks for both and connects as you. Close.

## 4. `A4`: /v: overrides the file's address
Close once the desktop shows. ✔ It connected to your host, not unreachable.invalid.

## 5. `A5`: /public
Answer the certificate question (if any) with `y`; close. ✔ No "always" choice; nothing saved.

## 6. `A6`: /admin
Close once connected. ✔ Console session, or a clear refusal.

## 7. `A7`: /restrictedAdmin
Close once connected. ✔ Connects, or the server's reason; no crash.

## 8. `A8`: /remoteGuard
Close once connected. ✔ Connects, or the server's reason; no crash.

## 9. `untrusted`: untrusted file, nothing allowed, audio off
Setup: the file asks for every drive, a printer, the clipboard and the microphone, with audio off; no `/allow`. 4 cases.
1. **A9** Read the trust summary in the terminal; check This PC. ✔ The summary lists them as off; no drives.
2. **F3** Copy text both ways. ✔ Nothing crosses.
3. **G7** Remote Sound settings, Input. ✔ No Remote Audio microphone.
4. **G2** *(last)* Play sound, then close. ✔ Nothing plays locally.

## 10. `A11`: --trust-file
Copy text both ways; close. ✔ The clipboard works without `/allow`.

## 11. `A12`: through the RD Gateway
Close once connected. ✔ It went through your gateway. *(Skipped if you entered none.)*

## 12. `fullscreen`: fullscreen with the connection bar
Setup: fullscreen, bar unpinned, shortcuts to the remote in fullscreen (keyboardhook 2). 4 cases.
1. **B4** Ctrl+Alt+Enter, move the window by its title bar, Ctrl+Alt+Enter. ✔ Window, then fullscreen; never black.
2. **E5** Fullscreen: Alt+Tab and the Windows key; then in a window. ✔ Remote in fullscreen, local in a window. *(Skips on WSLg.)*
3. **B5** Wait 2 s; hover the top edge; drag the bar; pin, unpin, minimize, restore. ✔ Hides with a slide, comes back on hover, every button works, shows "user @ host".
4. **A13** *(last)* Show the bar, click ×. ✔ Exits at once, no error.

## 13. `sized-utf8`: UTF-8 file with a fixed 1280×720 desktop
Setup: the file is UTF-8 without a BOM, 1280×720, no dynamic resolution. 2 cases.
1. **H1** Nothing to do. ✔ It connected.
2. **B1** *(last)* Overlay: read the Desktop line; close. ✔ Window and desktop 1280×720.

## 14. `B2`: dynamic resolution
Drag an edge; maximize; restore; close. ✔ The remote takes the window's size within about a second each time.

## 15. `B3`: smart sizing
Resize to about half, then larger; close. ✔ Scales smoothly; the remote size stays.

## 16. `no-bar`: fullscreen without the bar, shortcuts local
Setup: fullscreen, no connection bar, keyboardhook 0. 2 cases.
1. **E4** Alt+Tab. ✔ Switches local windows.
2. **B6** *(last)* Hover the top edge; Ctrl+Alt+Enter; close. ✔ No bar appeared.

## 17. `C1`: monitor list
No session: compare the printed `/l` list with your screens. ✔ Ids, sizes, positions and scales match.

## 18. `multimon`: fullscreen on the chosen monitors
Setup: multi-monitor on the monitors you chose. 3 cases. *(Skipped with one monitor.)*
1. **C2** Drag a remote window between monitors. ✔ One fullscreen window and taskbar per monitor; seamless.
2. **C5** Ctrl+Alt+Enter; Ctrl+Alt+PgDn and PgUp; Ctrl+Alt+Enter. ✔ One remote monitor in the window, switched by PgUp/PgDn, named in the title.
3. **C6** *(last)* Disconnect a chosen monitor in display settings, bring it back; close. ✔ The session follows both times.

## 19. `C3`: selectedmonitors subset
Look at which monitors are used; close. ✔ Only the first two chosen. *(Needs three monitors.)*

## 20. `C4`: span
Look at the taskbar; close. ✔ One remote monitor across the chosen ones. *(Needs two monitors.)*

## 21. `software`: software decoding, 400 ms audio buffer
Setup: `RUSTYTSC_DECODER=software`, `/audio-latency:400`. 2 cases.
1. **D3** Play a video; overlay. ✔ Same picture; Decode says software.
2. **G3** *(last)* Video with sound, overlay; close. ✔ Buffer near 400 ms; still in step.

## 22. `shm`: shm renderer, FreeRDP's audio backend
Setup: `RUSTYTSC_RENDERER=shm`, `RUSTYTSC_AUDIO=freerdp`. 2 cases.
1. **D4** Use the desktop, play the video; overlay. ✔ Correct; Renderer says shm.
2. **G4** *(last)* Play sound; overlay; close. ✔ You hear it; the Audio line says not playing.

## 23. `D5`: CPU with fullscreen video (release build)
Play the video fullscreen, press Enter in the runner, wait 15 s; close. ✔ At most 15% of one core.

## 24. `H3`: hostile values
Close once connected (or read the message). ✔ Clamped or rejected; no crash.

## 25. `H4`: system FreeRDP build
Use the desktop briefly; close. ✔ Same as A1 and D1. *(Needs the system build.)*

## 26. `H5`: reliable UDP
*(Not built yet: skipped.)*
