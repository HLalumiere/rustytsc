# Live test groups

The full live test in run order: 61 groups, one connection each. Each group is named after what it tests. Only the cases that need you are listed. The other 44 are **automatic**: the runner decides them from the session log, asks no verdict, and closes the session itself when one is a group's last. Each group's setup is in [`tests/live/cases.toml`](../tests/live/cases.toml), and [LIVE-TESTS.md](LIVE-TESTS.md) has the design and the catalogue by area. A unit test fails when this guide and the catalogue disagree on the groups, their order, or which cases need you.

## How a group runs
- The runner prints `=== Group N/47: <name> ... ===` and connects once. The session's own output goes to its log, not the terminal; only the certificate question and sign-in prompts show there.
- **The test panel:** each case that needs you shows in a panel at the top right of the session window, with its steps and pass criteria:
  1. do the steps, then click **Done** (D5: **Sample CPU**);
  2. the automatic checks appear in the panel: click **Pass**, **Fail**, **Skip** or **Retry**;
  3. as the group's last case, the runner then closes the session itself.

  Ctrl+Alt+F11 moves the panel to the bottom right, hides it, and brings it back. The terminal still works too: Enter for Done, `p`, `f`, `s` or `r` for the verdict, and a note when you type the verdict there (Enter for none).
- **In the terminal only** (*terminal* below): A13, A14, B6, the RemoteApp cases K1 to K11 (a RemoteApp session has no test panel), which test how the session closes, and C1, which has no window. Do the steps, close the session as they say, and give the verdict in the terminal.
- **Automatic cases** print one line with their verdict. Nothing to do, except A2, A3 and A27, which ask you to sign in, A18 and A19, which ask you about the file in the terminal, and U2, U4 and U5, which ask you in a dialog of the launcher's.
- **Retry** repeats the case in the same session, or reconnects if it had ended. Anything typed in the terminal before a question shows is ignored.
- If a session ends before its last case, the runner prints how it ended and its last log lines, fails that case's "session still open" check, and reconnects for the rest.
- A case this machine can't do is skipped with the reason. A group whose cases are all skipped doesn't connect.
- Skipped on WSLg: B9, D8, E6 (group 1), E5 (10), K11 (36), groups 13 to 15 with one monitor, the RD Gateway without one, D5 without a release build, H4 without the system build.

**Have ready before you start:** the launcher built for groups 40 to 45 (`bash scripts/cargo.sh build -p rustytsc`); rustytsc's desktop entry for B10 (`sudo bash scripts/install-desktop.sh`, then on WSL restart it once with `wsl --shutdown`); a local CUPS printer for J1 (on WSL, `sudo apt-get install cups printer-driver-cups-pdf` gives a `PDF` printer writing to `~/PDF`); a camera for L1 and a USB device your user can write to for L3 (on WSL, attached with usbipd-win; see LIVE-TESTS.md, section L); a keyring service for groups 31 to 35 (on WSLg, `sudo apt install gnome-keyring`); on the remote, a YouTube video, music (for 10 minutes), Word with a formatted table, and two files in Explorer; locally, a PNG, about 1 MB of text, and a file manager or a terminal for `wl-copy` and `wl-paste`.

## 1. `windowed-desktop`: a 1600×900 window with the everyday redirections
Setup: 1600×900 window, `--allow=clipboard,drives,microphone`; the file also asks for a printer and the drives `*;C:\;/tmp;/no/such/folder`, and has odd lines. About 40 minutes with G5's 10 minutes of music. Automatic: H5 (the reliable UDP tunnel comes up; fails if UDP 3389 doesn't get through), H2, A10, I2, G8.
1. **A1** Answer `a` at the certificate question. ✔ Desktop; title "<host> - Remote Desktop Connection"; no bar.
2. **B8** Move, resize from edges and corners, minimize, maximize, window menu; restore. ✔ All work.
3. **B10** Look at the session in the taskbar and the window switcher (on WSLg, Windows' taskbar and Alt+Tab). ✔ rustytsc's icon (a monitor with an orange badge), not a generic one or the penguin. *(Needs the desktop entry: `sudo bash scripts/install-desktop.sh`.)*
4. **B2** Drag an edge; maximize; restore. ✔ The remote takes the window's size within about a second each time.
5. **B7** Ctrl+Alt+F12, move a remote window, Ctrl+Alt+F12. ✔ Every overlay line filled and updating; it hides.
6. **B9** On a fractionally scaled monitor, windowed then fullscreen. ✔ Sharp 1:1, remote scale matches.
7. **D1** Start menu, context menus, tooltips, drag windows, scroll, type. ✔ No garbage, black or stale areas.
8. **E1** In Notepad: letters, digits, symbols, AltGr, dead keys, arrows, Home/End, F-keys; click out and back. ✔ Right characters; nothing sticks.
9. **E2** Outside the window toggle Caps and Num Lock; click in and type. ✔ Remote lock state matches.
10. **E3** Left, right, middle click; wheel both ways; horizontal wheel; back and forward in Explorer. ✔ All work.
11. **E6** Ctrl+Alt+M, move, click, Ctrl+Alt+M. ✔ Pointer locks, remote moves by deltas, released.
12. **F1** Local text with accents and an emoji into remote Notepad; remote text into a local editor. ✔ Exact both ways.
13. **F2** About 1 MB of text each way. ✔ Arrives, or is refused cleanly; no hang.
14. **F4** Remote image (Win+Shift+S) → `wl-paste -t image/png > /tmp/r.png`; local PNG (`wl-copy -t image/png < x.png`) → remote Paint. ✔ Whole, right colours and orientation.
15. **F5** Word table → LibreOffice (or `wl-paste -t text/rtf`); `wl-copy -t text/html '<b>bold</b> <i>italic</i>'` → remote Word. ✔ Formatting survives (remote HTML only if the host policy allows it).
16. **F6** Two files from remote Explorer → local file manager (or `wl-paste -t text/uri-list` + `cp`); a local file (`wl-copy -t text/uri-list file:///etc/hostname`) → remote desktop. ✔ Whole, with their names.
17. **I1** This PC: open the home drive, copy a file onto it. ✔ Home and removable media (on WSL the /mnt drives), never `/`; the file is in your Linux home.
18. **G1** Video with sound; overlay. ✔ No crackle, in step; Audio line near 150 ms, 0 underruns.
19. **D2** YouTube fullscreen on the remote for 30 s; overlay. ✔ Smooth; Codec H.264 AVC444v2, Decode on the GPU.
20. **D6** Video playing, overlay open: minimize 5 s, restore. ✔ Catches up at once; Frames near 0.
21. **D7** Keep still until YouTube hides its controls. ✔ The cursor disappears, no black square.
22. **D8** *(Not built yet: skipped.)*
23. **G6** Remote Sound settings, Input (or Voice Recorder); speak. ✔ Remote Audio microphone, level moves.
24. **G5** Music for 10 minutes, overlay open. ✔ No skips; 0 underruns; buffer near 150 ms; drift within ±0.5%.
25. **A14** *(terminal, last)* Start → your account → Sign out. ✔ The client exits with a readable reason.

## 2. `wrong-password`: a wrong password, then the right one
Automatic, but sign in: the runner sends a wrong password, then you type your username and password at the new prompt.

## 3. `fixed-size-utf8-file`: UTF-8 file, fixed 1280×720 desktop, address from /v:
Setup: a UTF-8 file naming `unreachable.invalid` as its computer, with `/v:` giving the real one; a fixed 1280×720 desktop with smart sizing. Automatic: A4 (connects through `/v:`), H1 (the UTF-8 file), B1 (the file's size).
1. **B3** Resize the window to about half, then larger. ✔ The desktop scales smoothly; the remote size stays 1280×720.

## 4. `admin-console`: /admin
Automatic.

## 5. `restricted-admin`: /restrictedAdmin
Automatic.

## 6. `remote-guard`: /remoteGuard
Automatic.

## 7. `untrusted-file`: untrusted file, nothing allowed, audio off
Setup: the file asks for every drive, a printer, the clipboard and the microphone, with audio off; no `--allow`. Automatic: A9, G7, G2 (the runner closes the session).
1. **F3** Copy text both ways. ✔ Nothing crosses.

## 8. `trust-file`: --trust-file
1. **A11** Copy text both ways. ✔ The clipboard works without `--allow`.

## 9. `rd-gateway`: through the RD Gateway
Automatic. *(Needs a gateway entered at the start.)*

## 10. `fullscreen-with-bar`: fullscreen with the connection bar
Setup: fullscreen, bar unpinned, shortcuts to the remote in fullscreen (keyboardhook 2).
1. **B4** Ctrl+Alt+Enter, move the window by its title bar, Ctrl+Alt+Enter. ✔ Window, then fullscreen; never black.
2. **E5** Fullscreen: Alt+Tab and the Windows key; then in a window. ✔ Remote in fullscreen, local in a window.
3. **B5** Wait 2 s; hover the top edge; drag the bar; pin, unpin, minimize, restore. ✔ Hides with a slide, comes back on hover, every button works, shows "user @ host".
4. **A13** *(terminal, last)* Show the bar, click ×. ✔ Exits at once, no error.

## 11. `fullscreen-no-bar`: fullscreen without the bar, shortcuts stay local
Setup: fullscreen, no connection bar, keyboardhook 0.
1. **E4** Alt+Tab. ✔ Switches local windows.
2. **B6** *(terminal, last)* Hover the top edge; Ctrl+Alt+Enter; close. ✔ No bar appeared.

## 12. `monitor-list`: /l
1. **C1** *(terminal)* No session: compare the printed `/l` list with your screens. ✔ Ids, sizes, positions and scales match.

## 13. `multi-monitor`: fullscreen on the chosen monitors
Setup: multi-monitor on the monitors you chose (two or more).
1. **C2** Drag a remote window between monitors. ✔ One fullscreen window and taskbar per monitor; seamless.
2. **C5** Ctrl+Alt+Enter; Ctrl+Alt+PgDn and PgUp; Ctrl+Alt+Enter. ✔ One remote monitor in the window, switched by PgUp/PgDn, named in the title.
3. **C6** Disconnect a chosen monitor in display settings, bring it back. ✔ The session follows both times.

## 14. `monitor-subset`: selectedmonitors with some of the monitors
Automatic. *(Needs three monitors.)*

## 15. `span-monitors`: one desktop stretched over the monitors
Automatic. *(Needs two monitors.)*

## 16. `software-decoding`: software H.264, a 400 ms audio buffer, a printer, a title of our own
Setup: `--decoder=software`, `--audio-latency=400`, `redirectprinters` with `--allow=printers`, `--title="rustytsc live test"`, and `--stats`, which opens the overlay at once.
1. **A23** Without pressing anything, look at the title bar and the window's top-left corner. ✔ The title reads "rustytsc live test" and the statistics overlay is already open.
2. **D3** Play a video; look at the overlay. ✔ Same picture; Decode says software.
3. **J1** In remote Notepad, type a line, File, Print, pick the redirected printer named after your default local one ("PDF (redirected N)"). ✔ Local printers listed, default marked; the page comes out locally (cups-pdf: a PDF in `~/PDF`). *(Needs a CUPS printer.)*
4. **G3** Video with sound; the overlay's Audio line. ✔ Buffer near 400 ms; still in step.

## 17. `cpu-drawing`: drawn on the CPU (shm), FreeRDP's audio backend, TCP only
Setup: `--renderer=shm`, `--audio-backend=freerdp`, `--tcp-only`. Automatic: H8 (no UDP tunnel comes up).
1. **D4** Use the desktop, play the video; overlay. ✔ Correct; Renderer says shm.
2. **G4** Play sound; overlay. ✔ You hear it; the Audio line says not playing.

## 18. `video-cpu-use`: CPU use with fullscreen video (release build)
1. **D5** Play the video fullscreen, click **Sample CPU** in the panel, wait 15 s. ✔ At most 15% of one core.

## 19. `hostile-file`: hostile values in the file
Automatic.

## 20. `system-freerdp`: built against the system's FreeRDP
Automatic. *(Needs the system build.)*

## 21. `signed-file`: a signed file
Automatic. The runner signs the file with a throwaway certificate it makes for the run.

## 22. `tampered-signed-file`: a signed file changed after signing
Automatic. Refused before connecting.

## 23. `auto-reconnect`: the connection cut, then everything comes back
Setup: the clipboard and drives allowed; `--test-drop=tcp:45` cuts the TCP connection 45 s after it is up.
1. **A15** Within the first 45 s, open Notepad and type a few words, and play a video with sound. Then wait for the cut; click Done once the session is back. ✔ "Reconnecting to … Attempt 1 of 20" shows in the middle of the window, then the session comes back by itself (no sign-in prompt), with Notepad and its text; typing and the mouse work.
2. **A24** Listen, copy text both ways and open This PC. A browser keeps the audio device that went away with the old connection: if it stays silent, reload the page. ✔ Sound plays again (by itself, or after the reload), the clipboard works both ways, and the home folder is still listed.

## 24. `udp-tunnel-break`: auto-reconnect after the UDP tunnel breaks
Automatic. Cuts the UDP tunnel's socket 20 s in; passes when the session comes back. Needs UDP 3389 to the host, as H5.

## 25. `reconnect-off-in-file`: auto-reconnect turned off
Automatic. `autoreconnection enabled:i:0`, then the connection is cut: the session ends with an error and doesn't try again.

## 26. `consent-no`: an untrusted file, and you say no
Automatic, but answer in the terminal: Enter at "Allow which?", then `n`. It must not connect.

## 27. `consent-allow-clipboard`: an untrusted file, the clipboard allowed
Automatic, but answer in the terminal: `1` (Clipboard) at "Allow which?", then `y`, then Enter (no) at "Don't ask again". It connects with the clipboard only.

## 28. `check-only`: --check
Automatic. Prints what the file and switches would do, then exits without connecting.

## 29. `set-overrides-file`: --set turns auto-reconnect off
Automatic. As group 25, with `--set="autoreconnection enabled:i:0"` instead of the file's line.

## 30. `version`: --version
Automatic. No session opens.

## 31. `remember-credentials`: /prompt, then the credentials are saved
Automatic, but answer in the terminal. The file names another user (`someone-else`); `/prompt` asks anyway. Type your own username and password, then `y` at "Remember these credentials". The first time, the keyring asks for a password for itself.

## 32. `saved-credentials`: signing in with the saved credentials
Automatic. After group 31 it signs in without asking.

## 33. `public-computer`: /public
Setup: `/public`. Automatic: A27 (it asks for the credentials although they're saved, and doesn't offer to remember them).
1. **A5** Answer the certificate question (if any) with `y` in the terminal, then type your username and password. ✔ No "always" choice; nothing saved.

## 34. `locked-keyring`: saved credentials from a locked keyring
Automatic, but unlock the keyring when it asks. Lock it just before this group in another terminal: `busctl --user call org.freedesktop.secrets /org/freedesktop/secrets org.freedesktop.Secret.Service Lock ao 1 /org/freedesktop/secrets/aliases/default`. On WSL it also locks whenever Linux restarts. The keyring asks for its password, then the session signs in with the saved credentials without asking for them.

## 35. `forget-credentials`: --forget
Automatic. No session opens; it removes what group 31 saved.

## 36. `remoteapp-notepad`: RemoteApp, Notepad in windows of its own
Setup: `--app=notepad`; Notepad opens as a window of its own. Every case is judged in the terminal (a RemoteApp session has no test panel). Automatic: K10 (the host sends Notepad's icons).
1. **K11** Look at Notepad in the taskbar and the window switcher. ✔ Notepad's own icon, from the remote computer. *(Needs a compositor with xdg-toplevel-icon, such as KDE Plasma: skipped on WSLg.)*
2. **K2** Click File, Edit and View on the menu bar, several times each, keeping the pointer on the menu bar (a menu used to show only once the pointer passed over it); Esc after each. Open View > Zoom, click into the submenu, Esc. ✔ Every menu shows at once above Notepad, with a thin grey border and no band along its bottom; the submenu stays open.
3. **K3** Drag Notepad by its title bar (onto another screen too, if you have one); click its text and type. ✔ It follows the pointer, whole; click and letters land where they show.
4. **K4** Drag its right, bottom, left and top edges and its bottom-right corner, bigger and smaller. ✔ Resize arrows; it follows live and the text rewraps; no band stays once you let go.
5. **K5** Maximize and restore with the button, then by double-clicking the title bar; minimize, restore from the taskbar. ✔ Each at once; the earlier size and place come back; nothing black.
6. **K6** Type a little; File > Save as; move the dialog, type a name, Cancel; type again. ✔ The dialog is its own window above Notepad with the blue outline; typing goes to it, then back to Notepad.
7. **K7** Shrink Notepad to about 400×300 from its corner, open Edit, Esc, make it large again. ✔ The whole menu shows, past Notepad's bottom edge; no white strip down its left edge, no white area beside or below it.
8. **K8** Type a word in a local window (this terminal), then click Notepad's text and type at once. ✔ The word stays local; Notepad's first letter shows.
9. **K1** *(terminal, last)* Close Notepad with its ×, Don't save. ✔ Within about 2 s the remote session is logged off (by us or by the server) and the client exits by itself; no other window (no terminal) shows meanwhile.

## 37. `remoteapp-200-percent`: RemoteApp on a screen at 200 %
Setup: `--app=notepad`, with the largest screen set to 200 % in the display settings before the group starts (Skip if you can't; set it back after). Judged in the terminal.
1. **K9** *(terminal)* Type; open File and its Recent submenu, Esc; drag the right edge; maximize, restore; point at the text and a menu; close Notepad with its ×, Don't save. ✔ Sharp and the size of a local window; menus open in place with one thin grey border, no black band; clicks land under the pointer; the cursor is local-sized (a little blocky on WSLg); outline and label in proportion; the session logs off.

## 38. `cameras-usb-location`: every camera and USB device, mstsc style, and a fixed location
Setup: 1600×900 window, `camerastoredirect:s:*`, `usbdevicestoredirect:s:*`, `--allow=cameras,usb`, `--location=48.8584,2.2945,35` (the Eiffel Tower). Needs a camera. Automatic: L2.
1. **L1** On the remote, Settings, Privacy & security, Camera; then open the Camera app. ✔ The local camera is listed with a live preview (on WSL the Camera app may stay black: USB/IP cuts frames from about 1280×720 up).
2. **L4** Location services must be on at the remote. In PowerShell there: `Add-Type -AssemblyName System.Device; $w = New-Object System.Device.Location.GeoCoordinateWatcher; $w.Start(); Start-Sleep 3; $w.Position.Location`, or open Maps. ✔ About 48.8584, 2.2945: Paris.

## 39. `one-usb-device`: one USB device by its ID
Setup: `usbdevicestoredirect:s:{usb_device}` (the first suitable USB device here), `--allow=usb`. Needs write access to the device (a udev rule).
1. **L3** On the remote, open Device Manager; locally, check the device is gone from Linux. ✔ It shows on the remote, redirected; it comes back locally after the session.

## 40. `dialog-connect`: the connection dialog, Save As, and its certificate and credentials dialogs
Setup: `rustytsc /prompt /edit <file>` (a 1600×900 window, an unknown line kept, saved credentials ignored), with the launcher cases' own settings folder, so FreeRDP's certificate store starts empty. You type your credentials in a dialog.
1. **U1** In the dialog: Show Options, look through the pages, mstsc's five first (Display shows 1600 × 900); menu, Save As `/tmp/rustytsc-u1.rdp`; Connect. Certificate dialog: tick "Don't ask me again", Yes. Credentials dialog: user name and password, Remember me off, OK. ✔ The pages show the file's settings; the dialog hides on Connect; both dialogs name the computer; the session connects; the saved file is applied as written (no consent question).

## 41. `launcher-consent`: an untrusted file opened with rustytsc, the clipboard allowed
Automatic, but answer in the consent dialog: switch Clipboard on (Printers stays off), tick "Don't ask me again for connections to this computer", Connect. It connects with the clipboard only.

## 42. `launcher-consent-remembered`: the same computer again, no question
Automatic. With 41's answer kept, a file for the same computer asking for no more connects without the dialog, the clipboard allowed.

## 43. `launcher-consent-cancel`: Cancel in the consent dialog
Automatic, but click Cancel in the consent dialog (it lists Drives and USB devices). Nothing connects, and rustytsc ends without an error.

## 44. `launcher-error`: a computer that can't be found
Automatic, but click OK in the error dialog that says the DNS name wasn't found (Show Log opens the session's log if a text viewer is installed).

## 45. `dialog-settings`: every setting in the dialog, search, advanced settings, the monitor picker
Setup: `rustytsc /edit <file>` (a 1600×900 window, the statistics overlay on and logged), with the launcher cases' own settings folder.
1. **U6** Show Options: the pages are listed down the side, mstsc's five first, and the window grows so the list shows whole (a page's settings may scroll); drop-downs show their whole value, every row has its description. Search `avc444`: one setting, with where it lives; switch it off (an undo arrow appears); clear the search. Tick "Show advanced settings": Graphics, Network and Diagnostics appear, and Graphics shows AVC444 off. Display › "Monitors to use" › Choose…: your monitors are listed; tick none, Apply. Hover a row and its control: the tooltip says what each choice does, not the description again. Security-sensitive rows (Clipboard, Drives, TLS…) show a yellow warning sign whose tooltip says why. Make the window taller: the pages grow with it. Hide Options: back to the compact size at once, edges fixed; Show Options again. Resize by hand, toggle advanced settings: the size stays. Pick a drop-down value, open the ☰ menu, move the dialog: no list stays behind. Proxy: HTTP brings the greyed proxy rows to life; Span on greys "Use all my monitors" (its tooltip says why). Menu › Save As `/tmp/rustytsc-u6.rdp`, then Connect (answer the certificate and credentials dialogs if they come). ✔ The page list shows whole and the window shrinks back; nothing cut, tooltips show; closed lists don't linger; dependent settings grey out and return; search finds it from any page; advanced pages come and go with the switch; the undo arrow shows; the picker lists this computer's monitors; it connects, and the statistics name a codec other than AVC444.

## 46. `file-session-options`: a file you wrote sets the session's own options
Automatic. `--trust-file` with `rustytsc renderer:s:shm`, the statistics overlay on and `rustytsc debug:s:stats`: it draws on the CPU and logs the statistics.

## 47. `file-untrusted-options`: an untrusted file can't set a proxy, protocols or logging
Automatic. The same keys plus a SOCKS proxy to nowhere and TLS and NLA off, from an untrusted file: it connects directly, the renderer applies, the debug logging doesn't.

## 48. `single-instance`: a later rustytsc hands its command line to the running one
Setup: close every other rustytsc window first. `rustytsc /edit <file>`, started as a user would (no `--new-instance`), with the launcher cases' own settings folder.
1. **U7** From the repository folder run `~/.cache/rustytsc/target/debug/rustytsc /edit local/livetest/U7.rdp`: the command ends at once and the same dialog comes forward, no second one. Run `~/.cache/rustytsc/target/debug/rustytsc` alone: it ends at once and a second dialog opens; close it. Connect in the first dialog (answer the certificate and credentials dialogs if they come). ✔ Both commands end at once; the same file brings its dialog forward; a plain start opens a second dialog; it connects.

## 49. `dialog-look`: the dialog's title, icon, light and dark, the project link
Setup: `rustytsc /edit <file>`, with the launcher cases' own settings folder.
1. **U8** The title reads "rustytsc - Remote Desktop Connection", the rustytsc icon at the left of the title bar; dark if your desktop is (on WSL: Windows' app mode). ☰ › Appearance › Light, then Dark, then Follow the system: each applies at once. The icon shows on the taskbar. Click "HLalumiere/rustytsc on GitHub" in the footer: the project's page opens in your browser. Connect (answer the certificate and credentials dialogs if they come). ✔ Title and icon show; the appearance switches at once and the system one matches your desktop; the link opens the page; the questions follow the appearance; it connects.

## 50. `directory`: the connections directory from the command line
Setup: the runner imports the case's file into a throwaway directory (`XDG_DATA_HOME=local/livetest/directory-data`, keyring-opened; removed with its keyring entry at the runner's next start), then runs `rustytsc --connect=U9`.
1. **U9** A session to the test computer starts without the dialog (answer the certificate and credentials dialogs if they come). From the repository folder run `XDG_DATA_HOME=local/livetest/directory-data ~/.cache/rustytsc/target/debug/rustytsc --list`: it prints U9 with the test computer and asks nothing. Run it with `--connect=Nope`: an error dialog says nothing is called "Nope"; close it. Close the session. ✔ The entry connects; `--list` shows it without asking; an unknown entry gives a clear error.

## 51. `manager`: the connection manager
Setup: the runner imports the case's file into the throwaway directory (as in 50), then runs a plain `rustytsc`.
1. **U10** The compact dialog opens, not the manager. Click Connections… beside Show Options: the manager opens and the dialog goes; its bottom line shows the version and the GitHub link, as the dialog's. The tree lists U10; click it: its computer shows on the right. + › New Group "Lab"; drag U10 onto Lab: a note says it now takes Lab's settings. Select Lab › Edit Group Settings… › Display: size 1280 × 720, Save. Select U10 › Edit…: the size row's tooltip says it is inherited from "Lab"; close the editor. Search `U10`: it shows with Lab beside it; clear it. Double-click U10 (answer the certificate and credentials dialogs if they come): a 1280 × 720 window, a green dot beside U10, and Active sessions lists it. Disconnect there: it ends and the list empties. Close the manager: the dialog comes back; close it. ✔ The dialog comes first, Connections… swaps it for the manager and closing the manager brings it back; groups, drag, inheritance, search and connect work; Disconnect ends the session.

## 52. `share`: share buttons in the footer
Setup: a plain `rustytsc`, with the launcher cases' own settings folder.
1. **U11** The dialog's bottom line ends with five logos in the text's colour (X, Bluesky, Reddit, Hacker News, Mastodon), each saying "Share rustytsc on …" on hover. Click X, Bluesky, Reddit and Hacker News in turn: each opens a new post or submission with the project's text and link (don't post; each may ask you to sign in). Click Mastodon: a box asks for your server; type it and Share: your server's share page opens. Click it again: the server is filled in. ☰ › Appearance › Light, then Dark: the logos follow. Connections…: the manager's bottom line has them too. Close both. ✔ Every logo opens its share page; Mastodon remembers the server; the logos follow the appearance; the manager has them.

## 53. `export`: export the directory with a password, merge it back
Setup: a plain `rustytsc` on an empty throwaway directory (`XDG_DATA_HOME=local/livetest/directory-data`).
1. **U12** Connections…: no connections yet. + › New Group `Lab` (create the directory if asked); with Lab selected, + › New Connection `U12`: any computer, a password (`test`), Save. Lab › Edit Group Settings… › Display: 1280 × 720, Save. Right-click U12 › Export with a Password…: a password twice, save `U12.rtd` in your home folder; ☰ › Export Directory… the same way as `All.rtd`. Change U12's computer to `changed.invalid` and Lab's size to 1024 × 768. With Lab still selected, ☰ › Import Files… › `All.rtd` (it goes to the top, not into Lab): a wrong password is refused, then the right one; Lab's size settings are listed as different (yours → the file's): Use Imported; Lab/U12 is listed as already there: Replace. One Lab group at the top; U12 has its first computer and a saved password; Lab is 1280 × 720 again. Right-click Lab › Import Files Here… › `U12.rtd`: no group question; Keep Both: U12 (2) in Lab. Import `All.rtd` again, Keep Both: no group question now. Close everything. ✔ Differences listed and applied; Replace restores; Keep Both numbers; identical groups join silently.

## 54. `manager-cli`: the manager from the command line
Setup: `rustytsc --manager` on an empty throwaway directory (`XDG_DATA_HOME=local/livetest/directory-data`).
1. **U13** Only the manager opens. Close it: nothing else opens and rustytsc ends. ✔ No connection dialog before or after.

## 55. `tabs`: connections in tabs of the manager
Setup: `rustytsc --manager` with the case's file imported into a throwaway directory (`XDG_DATA_HOME=local/livetest/directory-data`).
1. **U14** The manager has minimize, maximize and close; try each. Double-click U14: a tab opens with the remote desktop at the tab's size. The cursor follows and changes shape (over text: a solid black I-beam with a white edge; Notepad++ keeps the arrow, as with mstsc); still over a playing video, the pointer goes after a moment (no arrow left, no black square) and comes back when moved; Notepad takes typing; the wheel scrolls; resizing the manager: the picture keeps up while dragging, and the remote desktop takes the size right after. Double-click U14 again: the same tab comes forward. Another entry in the tree shows its details; U14 its tab again. Right-click › Connect in Own Window: the same session (Notepad still open) moves to a window like the manager's (title, minimize, maximize, close, ☰) and the tab closes. ☰ › Move to Tab: back in a tab, Notepad still open. No right-click menu on the tab: buttons at the end of the tab bar instead (tooltips): Statistics shows and hides the panel; Scaling › Smart Sizing stretches, › Keep Aspect Ratio adds black bars, › Resize the Remote Desktop resizes again; Full screen and Ctrl+Alt+Enter come back to the tab; Send Ctrl+Alt+Del; Move to its own window: a window again. Close it: the session ends, the manager stays. A new tab, closed with the ✕ at the end of the buttons (the tabs have none of their own): the session ends, the details come back, the pointer still shows. ✔ Picture, input, cursor and resizing right; moving to a window keeps the session; closing ends it and never the manager.

## 56. `windows`: a connection in a window like the manager's
Setup: `rustytsc --connect=U15` with the case's file imported into a throwaway directory (`XDG_DATA_HOME=local/livetest/directory-data`).
1. **U15** The session's window has the manager's title bar: U15 - rustytsc, minimize, maximize, close and ☰; no strip. The desktop fills it, sharp; mouse, typing and the wheel work; resizing: the picture keeps up while dragging, and the remote desktop takes the size right after; a video or window drags look smooth. ☰ › Send Ctrl+Alt+Del shows the security screen (Cancel). ☰ › Statistics shows the statistics panel over the picture, and again hides it; Next and Previous Monitor are greyed out. ☰ › Full Screen is full screen as before (connection bar with pin, statistics, minimize, restore, close); Restore on the bar, and Ctrl+Alt+Enter both ways, bring the same session back to the window. ☰ › Move to Tab opens the manager with U15 in a tab (Notepad still open); another entry in the tree shows its details and U15 its tab again; the tab bar's Move to its own window button makes it a window again; ☰ › Smart Sizing, Keep Aspect Ratio and Resize the Remote Desktop work and the menu marks the one chosen. Closing the window ends the session; closing the manager ends rustytsc. ✔ The manager's title bar and menu, every item works, the same session throughout.

## 57. `monitor-windows`: several monitors in a window like the manager's
Setup: `rustytsc --connect=U16` with the case's file (windowed, `use multimon`, your chosen monitors) imported into a throwaway directory (`XDG_DATA_HOME=local/livetest/directory-data`). Skipped with one monitor.
1. **U16** One window like the manager's, not one per monitor: U16 (monitor 1 of N) - rustytsc, one remote monitor in it. ☰ › Next Monitor and Previous Monitor, and Ctrl+Alt+PgDn and PgUp, switch the monitor and the title follows; clicks on another monitor land where you point. ☰ › Statistics shows the panel at the top left, checked in the menu; Ctrl+Alt+F12 hides it and unchecks it; ☰ › Statistics brings it back. Resizing: after a moment the monitor shown takes the window's size, sharp, no bars; so does the next one. ☰ › Full Screen covers all the monitors as before, each at its own monitor's size; Ctrl+Alt+Enter comes back to the window with one monitor; the statistics stay shown both ways. ☰ › Move to Tab: a tab titled U16 (monitor n of N), the monitor taking the tab's size; the tab bar's Next and Previous remote monitor buttons switch it and the title follows; Scaling › Smart Sizing gives the monitors their own sizes, › Resize the Remote Desktop fits again. Move to its own window, close the window, close the manager. ✔ One window, monitors switched by menu and keys (in the window and the tab) with the right title and pointer, statistics with a check that follows and kept through full screen, full screen as before.

## 58. `tab-clipboard`: the clipboard in a tab and a window like the manager's
Setup: `rustytsc --manager` with the case's file imported with the clipboard allowed (`--import=… --allow=clipboard`) into a throwaway directory (`XDG_DATA_HOME=local/livetest/directory-data`).
1. **U17** Double-click U17: its tab. Copy a line locally (`wl-copy 'from here'`, or a Windows app on WSLg); Ctrl+V in remote Notepad: it appears. Copy a remote line; paste it locally (`wl-paste`, or a local app): it comes; Ctrl+V in the manager's search field: it comes too; clear it. A part of a picture copied in remote Paint pastes in a local app that takes images, if you have one. Move to its own window: both directions again. Ctrl+Alt+Enter, copy a remote line, Ctrl+Alt+Enter back, paste locally: it comes. Close the window and the manager. ✔ Text both ways in the tab and the window, the manager's fields take the remote copy, a picture if tried, and still after full screen.

## 59. `classic-drawing`: classic drawing, without the graphics pipeline
Setup: 1600×900 window, `--set=rustytsc graphics pipeline:i:0`. Automatic: no `graphics: GPU pipeline` and no `decompress_planar failed` in the log.
1. **D9** Start menu, Notepad, a folder; type, scroll, drag a window. Resize the window, wait for the remote desktop to follow, use it again. ✔ Drawn correctly before and after the resize.

## 60. `questions`: questions over the window showing the connection
Setup: `rustytsc --manager` with the case's file (always ask for credentials) imported into a throwaway directory (`XDG_DATA_HOME=local/livetest/directory-data`).
1. **U18** Double-click U18: the credentials dialog (and the certificate one, if it comes) shows inside the manager, over the tab; sign in. Close the tab. Right-click › Connect in Own Window: the credentials dialog shows inside the new window; Cancel: the window closes, no error. Connect in Own Window again, sign in, close the window and the manager. ✔ Each question inside the window showing its connection; Cancel ends it quietly.

## 61. `tab-shortcuts`: shortcuts to the remote in a tab and a window like the manager's
Setup: `rustytsc --manager` with the case's file (`keyboardhook:i:1`) imported into a throwaway directory (`XDG_DATA_HOME=local/livetest/directory-data`). Skipped where the compositor can't pass shortcuts on.
1. **U19** Double-click U19 (allow rustytsc to take shortcuts if your desktop asks). Click the remote desktop; Alt+Tab and the Windows key reach the remote. Click the manager's search field; Alt+Tab switches your own windows. Click the desktop, move it to its own window: they reach the remote there too. Close the window and the manager. ✔ Shortcuts reach the remote while its desktop has focus, in a tab and a window; local otherwise.

