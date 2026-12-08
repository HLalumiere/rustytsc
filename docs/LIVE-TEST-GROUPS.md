# Live test groups

The full live test in run order: 49 groups, one connection each. Only the cases that need you are listed. The other 37 are **automatic**: the runner decides them from the session log, asks no verdict, and closes the session itself when one is a group's last. Each group's setup is in [`tests/live/cases.toml`](../tests/live/cases.toml), and [LIVE-TESTS.md](LIVE-TESTS.md) has the design and the catalogue by area. A unit test fails when this guide and the catalogue disagree on the groups, their order, or which cases need you.

## How a group runs
- The runner prints `=== Group N/49: <id> ... ===` and connects once. The session's own output goes to its log, not the terminal; only the certificate question and sign-in prompts show there.
- **The test panel:** each case that needs you shows in a panel at the top right of the session window, with its steps and pass criteria:
  1. do the steps, then click **Done** (D5: **Sample CPU**);
  2. the automatic checks appear in the panel: click **Pass**, **Fail**, **Skip** or **Retry**;
  3. as the group's last case, the runner then closes the session itself.

  Ctrl+Alt+F11 moves the panel to the bottom right, hides it, and brings it back. The terminal still works too: Enter for Done, `p`, `f`, `s` or `r` for the verdict, and a note when you type the verdict there (Enter for none).
- **In the terminal only** (*terminal* below): A13, A14, B6, the RemoteApp cases K1 to K9 (a RemoteApp session has no test panel), which test how the session closes, and C1, which has no window. Do the steps, close the session as they say, and give the verdict in the terminal.
- **Automatic cases** print one line with their verdict. Nothing to do, except A2 and A3, which ask you to sign in, and A18 and A19, which ask you about the file in the terminal.
- **Retry** repeats the case in the same session, or reconnects if it had ended. Anything typed in the terminal before a question shows is ignored.
- If a session ends before its last case, the runner prints how it ended and its last log lines, fails that case's "session still open" check, and reconnects for the rest.
- A case this machine can't do is skipped with the reason. A group whose cases are all skipped doesn't connect.
- Skipped on WSLg: B9, D8, E6 (group 1), E5 (12), groups 18 and 19 with one monitor, A12 without a gateway, D5 without a release build, H4 without the system build.

**Have ready before you start:** a local CUPS printer for J1 (on WSL, `sudo apt-get install cups printer-driver-cups-pdf` gives a `PDF` printer writing to `~/PDF`); a camera for L1 and a USB device your user can write to for L3 (on WSL, attached with usbipd-win; see LIVE-TESTS.md, section L); on the remote, a YouTube video, music (for 10 minutes), Word with a formatted table, and two files in Explorer; locally, a PNG, about 1 MB of text, and a file manager or a terminal for `wl-copy` and `wl-paste`.

## 1. `main`: windowed, clipboard, drives and microphone allowed
Setup: 1600×900 window, `--allow=clipboard,drives,microphone`; the file also asks for a printer and the drives `*;C:\;/tmp;/no/such/folder`, and has odd lines. About 40 minutes with G5's 10 minutes of music. Automatic: H2, A10, I2, G8.
1. **A1** Answer `a` at the certificate question. ✔ Desktop; title "<host> - Remote Desktop Connection"; no bar.
2. **B8** Move, resize from edges and corners, minimize, maximize, window menu; restore. ✔ All work.
3. **B7** Ctrl+Alt+F12, move a remote window, Ctrl+Alt+F12. ✔ Every overlay line filled and updating; it hides.
4. **B9** On a fractionally scaled monitor, windowed then fullscreen. ✔ Sharp 1:1, remote scale matches.
5. **D1** Start menu, context menus, tooltips, drag windows, scroll, type. ✔ No garbage, black or stale areas.
6. **E1** In Notepad: letters, digits, symbols, AltGr, dead keys, arrows, Home/End, F-keys; click out and back. ✔ Right characters; nothing sticks.
7. **E2** Outside the window toggle Caps and Num Lock; click in and type. ✔ Remote lock state matches.
8. **E3** Left, right, middle click; wheel both ways; horizontal wheel; back and forward in Explorer. ✔ All work.
9. **E6** Ctrl+Alt+M, move, click, Ctrl+Alt+M. ✔ Pointer locks, remote moves by deltas, released.
10. **F1** Local text with accents and an emoji into remote Notepad; remote text into a local editor. ✔ Exact both ways.
11. **F2** About 1 MB of text each way. ✔ Arrives, or is refused cleanly; no hang.
12. **F4** Remote image (Win+Shift+S) → `wl-paste -t image/png > /tmp/r.png`; local PNG (`wl-copy -t image/png < x.png`) → remote Paint. ✔ Whole, right colours and orientation.
13. **F5** Word table → LibreOffice (or `wl-paste -t text/rtf`); `wl-copy -t text/html '<b>bold</b> <i>italic</i>'` → remote Word. ✔ Formatting survives (remote HTML only if the host policy allows it).
14. **F6** Two files from remote Explorer → local file manager (or `wl-paste -t text/uri-list` + `cp`); a local file (`wl-copy -t text/uri-list file:///etc/hostname`) → remote desktop. ✔ Whole, with their names.
15. **I1** This PC: open the home drive, copy a file onto it. ✔ Home and removable media (on WSL the /mnt drives), never `/`; the file is in your Linux home.
16. **G1** Video with sound; overlay. ✔ No crackle, in step; Audio line near 150 ms, 0 underruns.
17. **D2** YouTube fullscreen on the remote for 30 s; overlay. ✔ Smooth; Codec H.264 AVC444v2, Decode on the GPU.
18. **D6** Video playing, overlay open: minimize 5 s, restore. ✔ Catches up at once; Frames near 0.
19. **D7** Keep still until YouTube hides its controls. ✔ The cursor disappears, no black square.
20. **D8** *(Not built yet: skipped.)*
21. **G6** Remote Sound settings, Input (or Voice Recorder); speak. ✔ Remote Audio microphone, level moves.
22. **G5** Music for 10 minutes, overlay open. ✔ No skips; 0 underruns; buffer near 150 ms; drift within ±0.5%.
23. **A14** *(terminal, last)* Start → your account → Sign out. ✔ The client exits with a readable reason.

## 2. `A2`: wrong password, then the right one
Automatic, but sign in: the runner sends a wrong password, then you type your username and password at the new prompt.

## 3. `A3`: /prompt with another user in the file
Automatic, but sign in: type your username and password at the prompts.

## 4. `A4`: /v: overrides the file's address
Automatic.

## 5. `A5`: /public
Answer the certificate question (if any) with `y` in the terminal. ✔ No "always" choice; nothing saved.

## 6. `A6`: /admin
Automatic.

## 7. `A7`: /restrictedAdmin
Automatic.

## 8. `A8`: /remoteGuard
Automatic.

## 9. `untrusted`: untrusted file, nothing allowed, audio off
Setup: the file asks for every drive, a printer, the clipboard and the microphone, with audio off; no `--allow`. Automatic: A9, G7, G2 (the runner closes the session).
1. **F3** Copy text both ways. ✔ Nothing crosses.

## 10. `A11`: --trust-file
Copy text both ways. ✔ The clipboard works without `--allow`.

## 11. `A12`: through the RD Gateway
Automatic.

## 12. `fullscreen`: fullscreen with the connection bar
Setup: fullscreen, bar unpinned, shortcuts to the remote in fullscreen (keyboardhook 2).
1. **B4** Ctrl+Alt+Enter, move the window by its title bar, Ctrl+Alt+Enter. ✔ Window, then fullscreen; never black.
2. **E5** Fullscreen: Alt+Tab and the Windows key; then in a window. ✔ Remote in fullscreen, local in a window.
3. **B5** Wait 2 s; hover the top edge; drag the bar; pin, unpin, minimize, restore. ✔ Hides with a slide, comes back on hover, every button works, shows "user @ host".
4. **A13** *(terminal, last)* Show the bar, click ×. ✔ Exits at once, no error.

## 13. `sized-utf8`: UTF-8 file with a fixed 1280×720 desktop
Automatic: H1, B1 (the runner closes the session).

## 14. `B2`: dynamic resolution
Drag an edge; maximize; restore. ✔ The remote takes the window's size within about a second each time.

## 15. `B3`: smart sizing
Resize to about half, then larger. ✔ Scales smoothly; the remote size stays.

## 16. `no-bar`: fullscreen without the bar, shortcuts local
Setup: fullscreen, no connection bar, keyboardhook 0.
1. **E4** Alt+Tab. ✔ Switches local windows.
2. **B6** *(terminal, last)* Hover the top edge; Ctrl+Alt+Enter; close. ✔ No bar appeared.

## 17. `C1`: monitor list
*(Terminal.)* No session: compare the printed `/l` list with your screens. ✔ Ids, sizes, positions and scales match.

## 18. `multimon`: fullscreen on the chosen monitors
Setup: multi-monitor on the monitors you chose (two or more).
1. **C2** Drag a remote window between monitors. ✔ One fullscreen window and taskbar per monitor; seamless.
2. **C5** Ctrl+Alt+Enter; Ctrl+Alt+PgDn and PgUp; Ctrl+Alt+Enter. ✔ One remote monitor in the window, switched by PgUp/PgDn, named in the title.
3. **C6** Disconnect a chosen monitor in display settings, bring it back. ✔ The session follows both times.

## 19. `C3`: selectedmonitors subset
Automatic. *(Needs three monitors.)*

## 20. `C4`: span
Automatic. *(Needs two monitors.)*

## 21. `software`: software decoding, 400 ms audio buffer, printers allowed
Setup: `--decoder=software`, `--audio-latency=400`, `redirectprinters` with `--allow=printers`.
1. **D3** Play a video; overlay. ✔ Same picture; Decode says software.
2. **J1** In remote Notepad, type a line, File, Print, pick the redirected printer named after your default local one ("PDF (redirected N)"). ✔ Local printers listed, default marked; the page comes out locally (cups-pdf: a PDF in `~/PDF`). *(Needs a CUPS printer.)*
3. **G3** Video with sound, overlay. ✔ Buffer near 400 ms; still in step.

## 22. `shm`: shm renderer, FreeRDP's audio backend
Setup: `--renderer=shm`, `--audio-backend=freerdp`.
1. **D4** Use the desktop, play the video; overlay. ✔ Correct; Renderer says shm.
2. **G4** Play sound; overlay. ✔ You hear it; the Audio line says not playing.

## 23. `D5`: CPU with fullscreen video (release build)
Play the video fullscreen, click **Sample CPU** in the panel, wait 15 s. ✔ At most 15% of one core.

## 24. `H3`: hostile values
Automatic.

## 25. `H4`: system FreeRDP build
Automatic. *(Needs the system build.)*

## 26. `H5`: reliable UDP
Automatic. Passes when the server's reliable UDP tunnel comes up (`transport: reliable UDP tunnel ready`); fails if the host or the network between doesn't let UDP 3389 through.

## 27. `H6`: signed file
Automatic. The runner signs the file with a throwaway certificate it makes for the run.

## 28. `H7`: signed file changed after signing
Automatic. Refused before connecting.

## 29. `H8`: --tcp-only
Automatic. Connects with no UDP tunnel.

## 30. `A15`: auto-reconnect after the connection breaks
Setup: `--test-drop=tcp:20` cuts the TCP connection 20 s after it is up.
1. **A15** Open Notepad and type a few words, then wait. ✔ "Reconnecting to … Attempt 1 of 20" shows in the middle of the window, then the session comes back by itself (no sign-in prompt), with Notepad and its text; typing and the mouse work.

## 31. `A16`: auto-reconnect after the UDP tunnel breaks
Automatic. Cuts the UDP tunnel's socket 20 s in; passes when the session comes back. Needs UDP 3389 to the host, as H5.

## 32. `A17`: auto-reconnect turned off
Automatic. `autoreconnection enabled:i:0`, then the connection is cut: the session ends with an error and doesn't try again.

## 33. `A18`: untrusted file, say no
Automatic, but answer in the terminal: Enter at "Allow which?", then `n`. It must not connect.

## 34. `A19`: untrusted file, allow the clipboard only
Automatic, but answer in the terminal: `1` (Clipboard) at "Allow which?", then `y`. It connects with the clipboard only.

## 35. `A20`: --check
Automatic. Prints what the file and switches would do, then exits without connecting.

## 36. `A21`: --set turns auto-reconnect off
Automatic. As A17, with `--set="autoreconnection enabled:i:0"` instead of the file's line.

## 37. `A22`: --version
Automatic. No session opens.

## 38. `A23`: --title and --stats
1. **A23** Without pressing anything, look at the title bar and the window's top-left corner. ✔ The title reads "rustytsc live test" and the statistics overlay is already open.

## 39. `A24`: sound, clipboard and drives after a reconnect
Setup: the clipboard and drives allowed; `--test-drop=tcp:45` cuts the connection 45 s in.
1. **A24** Before the cut, play a video with sound on the remote. Once the session is back, listen, copy text both ways and open This PC. A browser keeps the audio device that went away with the old connection: if it stays silent, reload the page. ✔ Sound plays again (by itself, or after the reload), the clipboard works both ways, and the home folder is still listed.

## 40. `A25`: remember the credentials
Automatic, but answer in the terminal: needs a keyring service (on WSLg, `sudo apt install gnome-keyring`). Type your username and password (`/prompt` asks even if some are saved), then `y` at "Remember these credentials". The first time, the keyring asks for a password for itself.

## 41. `A26`: saved credentials
Automatic. After A25 it signs in without asking.

## 42. `A27`: /public ignores the keyring
Automatic, but type your username and password at the prompts: it asks although credentials are saved, and doesn't offer to remember them.

## 43. `A29`: saved credentials from a locked keyring
Automatic, but unlock the keyring when it asks. After A25, lock the keyring just before this group in another terminal: `busctl --user call org.freedesktop.secrets /org/freedesktop/secrets org.freedesktop.Secret.Service Lock ao 1 /org/freedesktop/secrets/aliases/default`. On WSL it also locks whenever Linux restarts. The keyring asks for its password, then the session signs in with the saved credentials without asking for them.

## 44. `A28`: --forget
Automatic. No session opens; it removes what A25 saved.

## 45. `remoteapp`: RemoteApp, Notepad in windows of its own
Setup: `--app=notepad`; Notepad opens as a window of its own. Every case is judged in the terminal (a RemoteApp session has no test panel).
1. **K2** Click File, Edit and View on the menu bar, several times each, keeping the pointer on the menu bar (a menu used to show only once the pointer passed over it); Esc after each. Open View > Zoom, click into the submenu, Esc. ✔ Every menu shows at once above Notepad, with a thin grey border and no band along its bottom; the submenu stays open.
2. **K3** Drag Notepad by its title bar (onto another screen too, if you have one); click its text and type. ✔ It follows the pointer, whole; click and letters land where they show.
3. **K4** Drag its right, bottom, left and top edges and its bottom-right corner, bigger and smaller. ✔ Resize arrows; it follows live and the text rewraps; no band stays once you let go.
4. **K5** Maximize and restore with the button, then by double-clicking the title bar; minimize, restore from the taskbar. ✔ Each at once; the earlier size and place come back; nothing black.
5. **K6** Type a little; File > Save as; move the dialog, type a name, Cancel; type again. ✔ The dialog is its own window above Notepad with the blue outline; typing goes to it, then back to Notepad.
6. **K7** Shrink Notepad to about 400×300 from its corner, open Edit, Esc, make it large again. ✔ The whole menu shows, past Notepad's bottom edge; no white strip down its left edge, no white area beside or below it.
7. **K8** Type a word in a local window (this terminal), then click Notepad's text and type at once. ✔ The word stays local; Notepad's first letter shows.
8. **K1** *(terminal, last)* Close Notepad with its ×, Don't save. ✔ Within about 2 s the remote session is logged off (by us or by the server) and the client exits by itself; no other window (no terminal) shows meanwhile.

## 46. `K9`: RemoteApp on a screen at 200 %
Setup: `--app=notepad`, with the largest screen set to 200 % in the display settings before the group starts (Skip if you can't; set it back after). Judged in the terminal.
1. **K9** *(terminal)* Type; open File and its Recent submenu, Esc; drag the right edge; maximize, restore; point at the text and a menu; close Notepad with its ×, Don't save. ✔ Sharp and the size of a local window; menus open in place with one thin grey border, no black band; clicks land under the pointer; the cursor is local-sized (a little blocky on WSLg); outline and label in proportion; the session logs off.

## 47. `devices`: every camera and every USB device, mstsc style
Setup: 1600×900 window, `camerastoredirect:s:*`, `usbdevicestoredirect:s:*`, `--allow=cameras,usb`. Needs a camera. Automatic: L2.
1. **L1** On the remote, Settings, Privacy & security, Camera; then open the Camera app. ✔ The local camera is listed with a live preview (on WSL the Camera app may stay black: USB/IP cuts frames from about 1280×720 up).

## 48. `L3`: one USB device by its ID
Setup: `usbdevicestoredirect:s:{usb_device}` (the first USB device here), `--allow=usb`. Needs write access to the device (a udev rule).
1. **L3** On the remote, open Device Manager; locally, check the device is gone from Linux. ✔ It shows on the remote, redirected; it comes back locally after the session.

## 49. `L4`: a fixed location
Setup: `--location=48.8584,2.2945,35` (the Eiffel Tower). Location services must be on at the remote.
1. **L4** On the remote, in PowerShell: `Add-Type -AssemblyName System.Device; $w = New-Object System.Device.Location.GeoCoordinateWatcher; $w.Start(); Start-Sleep 3; $w.Position.Location`, or open Maps. ✔ About 48.8584, 2.2945: Paris.
