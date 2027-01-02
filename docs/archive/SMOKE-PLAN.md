# Plan: live cases to automatic smoke tests (2026-12-20)

**Progress (2026-12-20, branch live-to-smoke):** phase 1's runner and environment are in: addition 1 (`livetest run --unattended`, with the cases.toml fixes listed under Scripts), addition 2 (`tests/smoke/headless-env.sh`, the keyring and sound parts, and since phase 3 the seeded consent state: per-case settings folders in the runner, kept on --resume, with cases after a failed one skipped; the trusted-source and certificate seeds in scripts/consent-smoke.sh), `scripts/live-smoke.sh`, and the CI `smoke` job (step 4 below). New cases for the review's checks: A30 (A15 on the test server), A31 and A32 (R1), I3 (R2). Addition 3 is in too: `scripts/session-smoke.sh` (A13, A23's screen, B3, B4, B6, B7, C1, D4), `scripts/launcher-smoke.sh` (U1, U2, U3, U4, U5, U7, U9, U13, U18, U20, U24, R15, R16), tabs-smoke with R17, prefs-smoke with R18, and shortcut-smoke on the test server (U19, E4, E5); A23 is automatic. Their drivers are `tests/smoke/sample-server.sh` and `tests/smoke/pix.py` (plain python: PIL isn't on Ubuntu 24.04). Phase 2 is in too (additions 4, 5, 6 and 12): `scripts/input-smoke.sh` (E1, E2, E3, E6, R5, B5, and G6 up to the device opening: its opening, sound and closing need a server of our own that opens the channel), `scripts/outputs-smoke.sh` (B9, C2, C3, C4, C5, U16, R6; B9's window half waits for issue #22), rt-server and `scripts/rt-server-smoke.sh` (A2, A6, A7, A8, A14), and launcher-smoke with U10, U11 (with U8's project link) and R7. U14's and U15's resize and cursor parts and F6's notice move to phase 3 (rt-server's disp or clipboard); U8's look stays live (a person judges it). Phase 3 is in too (additions 7 to 11, and 10's location half): rt-server's clipboard, sound, display and devices modules, with `scripts/clip-smoke.sh` (F1-F6, A11, U17 in part, R3, R4), `scripts/sound-smoke.sh` (G1, G3, G5; G4 and R9 on CI), `scripts/display-smoke.sh` (B2, C6, D7, E7, U14's and U15's resize and pointer parts), `scripts/devices-smoke.sh` (I1, I2, L4, A9's and A10's server half) and `scripts/reconnect-smoke.sh` (A24); R19 is U25 and A29 runs in `scripts/consent-smoke.sh`, R20 is A33 to A35 (unattended runner cases). Phase 4 is in too (additions 13 and 14): rt-server's graphics pipeline (`tests/testserver/rt-gfx.c`) with `scripts/gfx-smoke.sh` (A1, D1, D3, D6, H4), its classic drawing and animation (`tests/testserver/rt-classic.c`) with `scripts/classic-smoke.sh` (D9, R8), and `scripts/flatpak-smoke.sh` in CI's flatpak job (R13). Addition 15 (K10, L1, J1) stays live (the user, 2026-12-20). See STATUS.md, "Live cases as smoke tests".

**Since (2026-12-27):** the cases the smoke tests cover have left the live catalogue, and what stays is combined: LIVE-TESTS.md, "Retired cases", says which script has which. The verdicts below are the plan's, as it was.

The plan as written: each of the 127 cases in tests/live/cases.toml (and the checks the code review's fixes need, R1 onward) sorted by whether it can run unattended against the test server, each verdict checked by a second reviewer. Counts, per-case verdicts, the harness additions ranked by cases removed, the scripts, what stays live, CI, and the harness map as read from the code.

{"smoke_now": 55, "smoke_with_addition": 66, "needs_windows": 15, "needs_real_desktop": 8, "needs_human": 2, "unit_test": 1}

## Per case

- **A1** smoke_with_addition (needs: rt-server stage 3 (rdpgfx), llvmpipe EGL confirmed, pixel helper): "graphics: GPU pipeline" needs an rdpgfx server; the Sample sends surface bits only.
- **A2** smoke_with_addition (needs: rt-server stage 1 (NLA + SAM file)): Sample accepts any password. Retry line is "The credentials were not accepted. Try again." on the pty.
- **A3** smoke_now (needs: unattended runner, headless env (so 'Remember' doesn't hit the real keyring))
- **A4** smoke_now (needs: unattended runner)
- **A5** smoke_now (needs: unattended runner): Optional: no PEM saved in a throwaway XDG_CONFIG_HOME.
- **A6** smoke_with_addition (needs: rt-server stage 1 (log ConsoleSession)): Plus a cheap unit test: /admin sets ConsoleSession.
- **A7** smoke_with_addition (needs: rt-server stage 1 (NLA + RestrictedAdminModeSupported))
- **A8** smoke_with_addition (needs: rt-server stage 1 (NLA)): Checker refutation accepted: the case only checks refuse-or-connect without a crash, and any NLA server reaches the same NTLM fallback/SEC_E_NO_CREDENTIALS path. A successful Remote Guard login is still not covered (Kerberos).
- **A9** smoke_now (needs: unattended runner, move to a test_server group): Fix the forbid: 'registered [    drive]' is vacuous on the Sample. Use 'Loading device service drive'.
- **A10** smoke_now (needs: unattended runner, move to test-server-window): forbid 'Loading device service printer', and require 'Loading device service drive' as the positive control.
- **A11** smoke_with_addition (needs: rt-server stage 2 cliprdr, wl-clipboard): The trust half (no 'redirections are off') runs today.
- **A12** needs_windows: RD Gateway: FreeRDP has no gateway server.
- **A13** smoke_now (needs: session-smoke script): vp hover at (800,0), then click Close at (1072,17); exit 0.
- **A14** smoke_with_addition (needs: rt-server stage 1 (ERRINFO_LOGOFF_BY_USER then Close))
- **A15** smoke_now (needs: unattended runner, new test_server group, --test-drop=tcp:10): Whether Notepad's state survives (ARC cookie) stays a Windows spot check.
- **A16** needs_windows: FreeRDP has no RDP-UDP server.
- **A17** smoke_now (needs: unattended runner)
- **A18** smoke_now (needs: unattended runner)
- **A19** smoke_now (needs: unattended runner): Add forbid 'Loading device service drive'.
- **A20** smoke_now (needs: unattended runner)
- **A21** smoke_now (needs: unattended runner)
- **A22** smoke_now (needs: unattended runner): Could also be a plain CI step.
- **A23** smoke_now (needs: unattended runner (set auto=true)): The exact-title get_tree check goes in session-smoke.
- **A24** smoke_with_addition (needs: rt-server stage 2 rdpsnd+cliprdr+rdpdr, PipeWire null sink, wl-clipboard)
- **A25** smoke_with_addition (needs: headless env (private unlocked gnome-keyring)): Search by kind=server, host=..., not server=.
- **A26** smoke_with_addition (needs: headless env, after A25 or seeded item)
- **A27** smoke_with_addition (needs: headless env, saved item from A25)
- **A28** smoke_with_addition (needs: headless env, add after=["A25"] (missing in cases.toml))
- **A29** smoke_with_addition (needs: headless env (gcr-prompter activatable), busctl Lock + vk typing): Its last live run failed, so this is worth automating. Unverified that gcr-prompter appears under sway.
- **B1** smoke_now (needs: unattended runner)
- **B2** smoke_with_addition (needs: rt-server stage 2 disp, swaymsg resize driver)
- **B3** smoke_now (needs: session-smoke script): The icon is 29x64. Drop the distinct-colours check (RFX/NSC is lossy). Depends on the renderer.
- **B4** smoke_now (needs: session-smoke script): The vk toggle needs the m12 modifier mask. The never-black check is weak without a gfx reset.
- **B5** smoke_with_addition (needs: vp press/release/drag, pixel helper): Minimize can't be done on sway; that part stays partial.
- **B6** smoke_now (needs: session-smoke script)
- **B7** smoke_now (needs: session-smoke script (move to a test_server group)): Assert on Updates/s and the TCP bitrate, not the graphics bitrate.
- **B8** needs_real_desktop: GNOME client-side decorations; sway uses server-side ones.
- **B9** smoke_with_addition (needs: fractional-scale output, disp (stage 2) for the windowed half, rt-server stage 1 for DesktopScaleFactor): Checker refutation accepted: without disp the Sample can't keep 1:1 across toggles. A fullscreen start works today.
- **B10** needs_real_desktop: Taskbar icon. app_id and .desktop Icon= can move to packaging tests.
- **C1** smoke_now (needs: session-smoke script (create_output)): /l compared against swaymsg get_outputs; no server.
- **C2** smoke_with_addition (needs: multi-output sway, llvmpipe EGL confirmed, server debug log)
- **C3** smoke_with_addition (needs: multi-output sway, llvmpipe EGL, monitor ids from env)
- **C4** smoke_with_addition (needs: multi-output sway, llvmpipe EGL, server debug log)
- **C5** smoke_with_addition (needs: multi-output sway, llvmpipe EGL)
- **C6** smoke_with_addition (needs: multi-output with unplug, llvmpipe EGL, rt-server stage 2 disp): The client half runs on the Sample. Check that sway 1.9 has unplug.
- **D1** smoke_with_addition (needs: rt-server stage 3 rdpgfx + reference dump, llvmpipe EGL, pixel helper)
- **D2** needs_real_desktop: NVDEC/VA-API hardware.
- **D3** smoke_with_addition (needs: rt-server stage 3 + WITH_FFMPEG (x264), llvmpipe EGL)
- **D4** smoke_now (needs: session-smoke script (move to a test_server group)): Use a floating 1600x900 window, or scale the icon box.
- **D5** needs_real_desktop: A CPU budget on a real GPU; CI numbers are noise.
- **D6** smoke_with_addition (needs: rt-server stage 3 continuous frames, scratchpad as minimize)
- **D7** smoke_with_addition (needs: rt-server stage 2 pointer PDUs/cursor channel)
- **D8** needs_real_desktop: Needs hardware decode on the GPU that draws, and Windows' own encoder (the drawing itself: tests in `crates/session/src/render/video.rs`).
- **D9** smoke_with_addition (needs: rt-server classic planar/interleaved bitmaps + DesktopResize): The Sample's 'g' reactivation is a useful extra check today.
- **E1** smoke_with_addition (needs: server debug log, one vk process holding Shift across the focus switch): Skip g/x/r/i/c; ignore focus-in Tab releases; codes are logged as 0x%04X. Layouts and AltGr stay a Windows spot check.
- **E2** smoke_with_addition (needs: vk locked modifiers, server debug log)
- **E3** smoke_with_addition (needs: vp axis, server debug log, floating 1600x900 window)
- **E4** smoke_now (needs: shortcut-smoke pointed at the test server)
- **E5** smoke_now (needs: shortcut-smoke pointed at the test server): Ctrl+Alt+Enter needs vk m12.
- **E6** smoke_with_addition (needs: vp relative motion, server debug log)
- **E7** smoke_with_addition (needs: rt-server stage 2 mouse cursor channel)
- **F1** smoke_with_addition (needs: rt-server stage 2 cliprdr, wl-clipboard)
- **F2** smoke_with_addition (needs: rt-server stage 2 cliprdr, wl-clipboard)
- **F3** smoke_with_addition (needs: rt-server stage 2 cliprdr, wl-clipboard): A weaker client-only version (--debug=clip forbids) runs now.
- **F4** smoke_with_addition (needs: rt-server stage 2 cliprdr (DIB/PNG), wl-clipboard, pixel helper)
- **F5** smoke_with_addition (needs: rt-server stage 2 cliprdr (RTF/HTML), wl-clipboard)
- **F6** smoke_with_addition (needs: rt-server stage 2 cliprdr files, wl-clipboard, fake Notifications, no-FUSE env)
- **G1** smoke_with_addition (needs: rt-server stage 2 rdpsnd sine, PipeWire null sink + pw-record): Format line is 'WAVE_FORMAT_PCM'; capture with pw-record, not the 10 s WAV.
- **G2** smoke_now (needs: unattended runner)
- **G3** smoke_with_addition (needs: rt-server stage 2 rdpsnd, PipeWire): Read the buffer from the 'stats: Audio' lines.
- **G4** smoke_with_addition (needs: pipewire-pulse (headless env), rt-server stage 2 rdpsnd): The log half runs on the Sample once pipewire-pulse is up.
- **G5** smoke_with_addition (needs: rt-server stage 2 rdpsnd with skewed clock, PipeWire): Nightly soak.
- **G6** smoke_with_addition (needs: headless env (pipewire-pulse + virtual source), vk 'r'): Works on the Sample as it is.
- **G7** smoke_now (needs: unattended runner)
- **G8** smoke_now (needs: unattended runner)
- **H1** smoke_now (needs: unattended runner)
- **H2** smoke_now (needs: unattended runner): No split needed; --only skips B8 and B10.
- **H3** smoke_now (needs: unattended runner, reject death by signal under exit=any)
- **H4** smoke_with_addition (needs: freerdp3-dev + --features system build, rt-server stage 3): binary('system') ignores CARGO_TARGET_DIR.
- **H5** needs_windows: No RDP-UDP server. The fallback half is already seen on the Sample.
- **H6** smoke_now (needs: unattended runner)
- **H7** smoke_now (needs: unattended runner)
- **H8** smoke_now (needs: unattended runner, own test_server group): Checker refutation accepted: the Sample already sends the multitransport request, so no own server is needed. Add forbid 'setting up a reliable UDP tunnel'. Counted as smoke_now like A9/L2 (only a cases.toml move).
- **I1** smoke_with_addition (needs: rt-server stage 2 rdpdr)
- **I2** smoke_with_addition (needs: rt-server stage 2 rdpdr): Two of its three lines pass on the Sample today.
- **J1** smoke_with_addition (needs: rt-server rdpdr printer IRPs, private cupsd): L effort; last.
- **K1** needs_windows: Windows really logging off. The client sequence could later use the K10 fake.
- **K2** needs_windows
- **K3** needs_windows
- **K4** needs_windows
- **K5** needs_windows
- **K6** needs_windows
- **K7** needs_windows
- **K8** needs_windows
- **K9** needs_windows
- **K10** smoke_with_addition (needs: fake RemoteApp server (rail + window orders)): Low value for an L effort unless the fake is built anyway.
- **K11** needs_real_desktop: Taskbar.
- **L1** smoke_with_addition (needs: v4l2loopback + feeder, rt-server rdpecam): Not on GitHub runners.
- **L2** smoke_now (needs: unattended runner, own test_server group, sysfs override for the USB list): Hazard: usbdevicestoredirect * makes libusb open real devices and log ERRORs.
- **L3** needs_real_desktop: Real USB device plus Windows.
- **L4** smoke_with_addition (needs: rt-server stage 2 location)
- **S1** smoke_now (needs: unattended runner): Also forbid 'EGL unavailable'.
- **S2** smoke_now (needs: unattended runner): Also forbid 'EGL unavailable'. tls/nla keys belong in a unit test.
- **U1** smoke_now (needs: launcher-smoke script): Use Alt+Y (Enter rejects) and GDK_DEBUG=no-portals for the file chooser.
- **U2** smoke_now (needs: launcher-smoke script)
- **U3** smoke_now (needs: seeded consent file (headless env))
- **U4** smoke_now (needs: launcher-smoke script): its expected line now reads '(the user declined)', as app.rs prints (fixed in phase 1).
- **U5** smoke_now (needs: launcher-smoke script)
- **U6** needs_human: Layout and look. Search, advanced pages and Span can become unit tests.
- **U7** smoke_now (needs: launcher-smoke script on a private bus)
- **U8** needs_human: Icon and theme following the desktop. Title, appearance file and link can be checked partly.
- **U9** smoke_now (needs: launcher-smoke script, keyring (headless env in CI))
- **U10** smoke_with_addition (needs: vp drag, server debug log): Or use 'New Connection Here' inside Lab to avoid DnD.
- **U11** smoke_with_addition (needs: fake https URI handler + GDK_DEBUG=no-portals)
- **U12** unit_test: Add an export/re-import round-trip test plus a manager-level top-level import test.
- **U13** smoke_now (needs: launcher-smoke script)
- **U14** smoke_with_addition (needs: server debug log, pixel helper, vp axis, disp/cursor for the rest): Avoid the Sample's hot keys when typing.
- **U15** smoke_with_addition (needs: server debug log, pixel helper, disp for the resize): 'tab perf:' isn't a Statistics signal; use pixels or --debug=stats.
- **U16** smoke_with_addition (needs: multi-output (scale 1.25), llvmpipe EGL, server debug log): Catches the recent edge-click bug. Cursor size stays live.
- **U17** smoke_with_addition (needs: rt-server stage 2 cliprdr, wl-clipboard)
- **U18** smoke_now (needs: launcher-smoke script): Check the 'session 3' numbering first.
- **U19** smoke_now (needs: shortcut-smoke pointed at the test server)
- **U20** smoke_now (needs: launcher-smoke script, pixel helper)
- **U21** smoke_now (needs: unattended runner)
- **U22** smoke_now (needs: unattended runner)
- **U23** smoke_now (needs: tabs-smoke already covers it): Drop the live case, or add a Sample-backed variant.
- **U24** smoke_now (needs: launcher-smoke script, keyring)
- **R1** smoke_with_addition (needs: fresh consent store per run (throwaway XDG_CONFIG_HOME for sessions)): Checker refutation accepted: answering y writes the real consent file and breaks A18/A19. The --check variant goes like A20.
- **R2** smoke_now (needs: unattended runner (new case)): forbid drive [home]/[_tmp]/[*]/[gvfs]; require [work].
- **R3** smoke_with_addition (needs: rt-server stage 2 cliprdr x2, wl-clipboard) Done (phase 3): scripts/clip-smoke.sh, two session processes on two connections, and a session of its own with the manager's tab.
- **R4** smoke_with_addition (needs: rt-server stage 2 cliprdr files, no-FUSE env) Done (phase 3): scripts/clip-smoke.sh, 1 PiB declared, unsized, and a file that fits but leaves under 1 GB, refused with no range asked and nothing written; CLIP_BREAK=r4 is the control.
- **R5** smoke_with_addition (needs: vk locked modifiers, server debug log)
- **R6** smoke_with_addition (needs: multi-output, llvmpipe EGL, server debug log): Assert that Ctrl-up comes after the click, not an exact sequence.
- **R7** smoke_with_addition (needs: vp press/release split, server debug log)
- **R8** smoke_with_addition (needs: server that animates on its own (rt-server timer), pixel helper): Measure the time from the click to A's picture. Done (phase 4): scripts/classic-smoke.sh, 45 s hidden at 60 fps, moving again within 1.5 s, memory flat, the app answering on D-Bus; a client with the fix reverted fails.
- **R9** smoke_with_addition (needs: rt-server stage 2 rdpsnd, private PipeWire): The second variant's expected line is wrong; see the check. Written (phase 3): scripts/sound-smoke.sh, with finding 30; it runs on CI only (it needs the run's own PipeWire).
- **R10** needs_windows: Rail placement. Unit-tested.
- **R11** needs_windows: Which windows Windows cloaks. Unit-tested.
- **R12** needs_real_desktop: Frame rate on a real GPU with rdpgfx.
- **R13** smoke_with_addition (needs: flatpak-run prefs-smoke in the CI flatpak job): No flatpak here. Done (phase 4): scripts/flatpak-smoke.sh in CI's flatpak job, not a prefs-smoke variant (the image can't run sway, vk or vp): the bundle installed for the user, the bus and tools from the GNOME runtime, the image's Xvfb; locally the debug build behind xdg-dbus-proxy with the manifest's rules; 0.86.3 fails it.
- **R14** needs_windows: Needs an RD Gateway. Unit-tested.
- **R15** smoke_now (needs: launcher-smoke script (vk text helper))
- **R16** smoke_now (needs: launcher-smoke script)
- **R17** smoke_now (needs: tabs-smoke extension (fakesession))
- **R18** smoke_now (needs: prefs-smoke extension)
- **R19** smoke_with_addition (needs: trusted source seeded in home A, separate PEM-seeded and unseeded runs): Checker refutation accepted: as written, home A already strips the drives, so the test proves nothing. Done (phase 3): U25 in scripts/consent-smoke.sh, the trusted source seeded in home A (saved-files), homes with and without the server's PEM; the drive, the accepted certificate and the log file checked; the rest of finding 7 in the directory crate's unit tests.
- **R20** smoke_with_addition (needs: fresh consent store, three groups chained with after=): Checker refutation accepted: answer 'Allow which?' as well, or it hangs. Done (phase 3): A33, A34, A35, `config = "consent-kdc"`.

## Additions, ranked

- **1. Unattended runner mode (livetest run --unattended)** (S), 29: A3, A4, A5, A9, A10, A15, A17, A18, A19, A20, A21, A22, A23, B1, G2, G7, G8, H1, H2, H3, H6, H7, H8, L2, S1, S2, U21, U22, R2. Picks the auto + test_server cases and never calls ask(). Exits nonzero on failure. Writes results to a directory it's given, not docs/live-results. Monitor ids come from env. Fails exit=any on death by signal. Comes with cases.toml edits: move A9/A10/A15/H8/L2 into test_server groups, set A23 auto, fix the A9/A10 forbids, add R2. 29 cases.
- **2. Headless env wrapper + fresh state** (S), 9: U3, A25, A26, A27, A28, A29, R1, R19, R20. tests/smoke/headless-env.sh: dbus-run-session, throwaway HOME/XDG_* (sessions too, so consent never hits the real file), gnome-keyring --unlock, PipeWire + null sink + virtual source, the headless sway. Seeds consent/keyring/trusted-source state. A prerequisite for CI and for every other item. 9 cases.
- **3. session-smoke.sh + launcher-smoke.sh (drive scripts on the Sample with existing vk/vp/swaymsg/grim + a plain-python pixel helper)** (M), 25: A13, B3, B4, B6, B7, C1, D4, E4, E5, U1, U2, U4, U5, U7, U9, U13, U18, U19, U20, U23, U24, R15, R16, R17, R18. Two scripts in the tabs-smoke style. Prefer mnemonics to coordinates. Retarget shortcut-smoke at 127.0.0.1:33890. Extend tabs-smoke (R17) and prefs-smoke (R18). U23 is already covered. 25 cases.
- **4. Server debug log (WLOG_LEVEL=DEBUG, require_server_log) + vk/vp extensions** (S), 9: E1, E2, E3, E6, G6, R5, R7, B5, U10. Sets the log level in testserver.rs, and adds server-log keys checked from the case's start. vk: locked modifiers. vp: press/release, drag, axis, relative motion. 9 cases, and strengthens B1, C2, U14, U15 and U20.
- **5. Multi-output sway + llvmpipe EGL confirmed** (S), 7: C2, C3, C4, C5, U16, R6, B9. First run --capabilities under the pixman sway; multi-monitor refuses without the GPU renderer, and this is the main risk. Then WLR_HEADLESS_OUTPUTS/create_output, scale 1.25/1.5, and unplug. 7 cases.
- **6. rt-server stage 1 (NLA+SAM, restricted admin, logoff errinfo, log console/monitors)** (S), 5: A2, A6, A7, A8, A14. tests/testserver/rt-server.c, built from sfreerdp.c against the built libfreerdp-server3, with a FIFO control channel. 5 cases, and makes the A25-A29, B9 and C4 checks real.
- **7. rt-server stage 2: cliprdr + wl-clipboard** (M), 10: F1, F2, F3, F4, F5, F6, A11, U17, R3, R4. Echo and log format lists. Serve text/DIB/PNG/RTF/HTML/files, and a huge declared size for R4. 10 cases.
- **8. rt-server stage 2: rdpsnd sine + pw-record** (S), 5: G1, G3, G4, G5, R9. SendSamples on a timer. G5 is a nightly soak. 5 cases.
- **9. rt-server stage 2: disp** (S), 4: B2, C6, U14, U15. Log the layout, then RFX reset + DesktopResize. 4 cases (also completes U16 and B9).
- **10. rt-server stage 2: cursor channel/pointer PDUs + location** (S), 3: E7, D7, L4. 3 cases.
- **11. rt-server stage 2: rdpdr** (M), 3: I1, I2, A24. Announce, log devices, one file write. A24 also needs items 7 and 8. 3 cases.
- **12. Fake URI handler / notifications** (S), 1: U11. Also the F6 notice and the U8 link.
- **13. Odd ones** (M), 3: R8, D9, R13. A self-animating server, classic planar bitmaps, and a flatpak-run prefs-smoke in the CI flatpak job.
- **14. rt-server stage 3 rdpgfx (+WITH_FFMPEG for AVC420)** (L), 5: A1, D1, D6, H4, D3. About 400 lines modelled on shadow_rdpgfx.c. Alternative: shadow on Xvfb.
- **15. Large fakes** (L), 3: K10, L1, J1. A rail fake, v4l2loopback + rdpecam (not on GitHub CI), cupsd + rdpdr printer. Lowest value per effort; may stay live. Left live (the user, 2026-12-20).

## Scripts

Five entry points, all run inside tests/smoke/headless-env.sh:
(a) `livetest run --unattended`: 29 runner cases plus 8 that need fresh state (A25-A28, U3, R1, R19, R20). These are logs, pty answers and exit codes only.
(b) scripts/session-smoke.sh: rustytsc-session on the Sample, driven with vk/vp/swaymsg/grim, with the server log read for input. A13 B3-B7 C1 D4 E1-E6 G6 R5 R7, then C2-C6 R6 U16 once multi-output works.
(c) scripts/launcher-smoke.sh: the launcher on the Sample or fakesession. U1 U2 U4 U5 U7 U9 U10 U11 U13 U14 U15 U18 U20 U24 R15 R16. Plus the existing tabs-smoke (U23, +R17), prefs-smoke (+R18) and shortcut-smoke retargeted at the test server (E4 E5 U19).
(d) scripts/rt-server-smoke.sh: the cases that need our own server, staged as the server grows (A2 A6-A8 A14, then F*, G*, I*, B2, E7, D7, L4, then gfx).
(e) the existing scripts/test-server.sh hostprobe check.
Phase 1 (runner, env, scripts b/c with today's tools) takes 63 of the 147 cases off the live list. Phase 2 (debug log, vk/vp, multi-output, stage 1, URI shim; all S) brings it to 85. Phase 3 (stage 2) brings it to 110. Phase 4 brings it to 121.
Fix in cases.toml regardless:
- U4's require_log is stale: app.rs:1031 says '(the user declined)', so U4 fails even live.
- A28 lacks after=A25.
- H3's exit=any passes a SIGSEGV.
- The A9/A10 forbids are vacuous on the Sample.
- S1/S2 should also forbid 'EGL unavailable'.
- L2 needs a USB sysfs override, or libusb logs ERRORs on machines with sharable devices.

## Remaining live

25 of 147 stay live (21 of the 127 cases in cases.toml, plus R10, R11, R12 and R14). U12 becomes a unit test.
- Needs Windows (15):
  - A12 and R14: an RD Gateway (none exists outside Windows).
  - A16 and H5: RDP-UDP (FreeRDP has no server side).
  - K1-K9: real RemoteApp Notepad windows, judged by eye.
  - R10 and R11: how Windows places and cloaks RemoteApp windows.
- Needs a real desktop (8):
  - B8: GNOME client-side decorations.
  - B10 and K11: the taskbar/switcher icon.
  - D2 and D8: GPU decoding and dmabuf.
  - D5: the CPU budget.
  - L3: a real USB device.
  - R12: multi-monitor frame rate.
- Needs a person (2): U6 and U8, layout and theme.
Keep one short Windows spot-check session for the parts the Sample can't show:
- Windows' AVC444/gfx (A1, D1);
- Notepad surviving a reconnect (A15);
- AltGr layouts (E1);
- Word/Snipping clipboard formats (F4, F5);
- real cursor shapes (E7, U14);
- a successful Remote Guard login (A8).
Verify these first, because each blocks a group of cases:
- llvmpipe EGL under the pixman sway (blocks C2-C6, U16, R6 and parts of B3/S1);
- gcr-prompter under sway (A29);
- that `output unplug` exists in sway 1.9 (C6);
- the no-FUSE path (R4, F6).

## CI

**Since 1.0.7 (2026-12-22):** the job is five, one per shard of the list in `scripts/smoke.sh`, side by side; `scripts/smoke.sh --check` keeps the list whole, and each script has a port of its own (STATUS.md, "Faster smoke tests"). **Since V5 of [PROTOCOLS-PLAN.md](../PROTOCOLS-PLAN.md) (2026-12-22):** six, the sixth being VNC's (`vnc`: the session against TigerVNC's Xvnc, and the RFB crate's probe against Xvnc and x11vnc, both servers on the runner); what a script skips for want of a server fails there (`SMOKE_REQUIRE_XVNC` and the like). What follows is the plan as it was written.

Add a 'smoke' job on ubuntu-24.04, or an ubuntu:26.04 container if sway 1.9 lacks unplug or libadwaita 1.5 coordinates differ (prefer mnemonics to coordinates).
1. apt install sway, grim, wl-clipboard, pipewire, pipewire-pulse, wireplumber, gnome-keyring, dbus, python3-pil and ninja-build.
2. Set CARGO_TARGET_DIR=$GITHUB_WORKSPACE/target and a private 0700 XDG_RUNTIME_DIR.
3. actions/cache ~/.cache/rustytsc/test-server, keyed on vendor/FreeRDP's commit (rt-server is built there as well).
4. After `cargo build --workspace --all-targets`, run inside headless-env.sh:
   - scripts/test-server.sh;
   - tabs-, prefs- and shortcut-smoke;
   - `livetest run --unattended --results-dir=$RUNNER_TEMP/live` (exits nonzero on failure, never writes docs/live-results);
   - session-smoke and launcher-smoke.
5. Upload logs, grim PNGs and test-server.log on failure.
Run it per push, and keep under 60 min by sharing one server and one sway per script.
Nightly only: G5's 10-minute soak and the stage-3 gfx/H.264 cases.
R13 goes in the existing flatpak job (privileged gnome-51 container) as a flatpak-run prefs-smoke variant.
Not in CI: L1 (v4l2loopback), J1 maybe (cupsd is possible), D2/D5/D8, and the cases that need Windows.

## Harness map

```json
{
 "sample_server": "SOURCE AND BUILD. vendor/FreeRDP/server/Sample has sfreerdp.c (1561 lines), sf_rdpsnd.c, sf_audin.c, sf_encomsp.c and sf_ainput.c. scripts/test-server.sh builds it once into ~/.cache/rustytsc/test-server. The build turns WITH_SERVER, WITH_SERVER_CHANNELS and WITH_SAMPLE on, and turns WITH_FFMPEG, OPENH264, X11, SHADOW and PROXY off.\n\nThe build's CMakeCache has CHANNEL_*_SERVER on for: ainput, audin, cliprdr, disp, drdynvc, echo, encomsp, location, rail, rdpdr, rdpecam, rdpei, rdpemsc, rdpgfx, rdpsnd, remdesk and telemetry. `nm -D` confirms all of their *_server_context_new functions are in server/common/libfreerdp-server3.so. The Sample itself uses only rdpsnd, audin, encomsp and ainput.\n\nSECURITY (test_peer_mainloop, sfreerdp.c:1181-1190)\n- Standard RDP security TRUE, TLS TRUE, NLA FALSE, Ext FALSE, ENCRYPTION_LEVEL_CLIENT_COMPATIBLE.\n- There is no Logon callback, so any account is accepted and nothing is checked.\n- There is no NLA, Kerberos, restricted admin or remote guard.\n\nGRAPHICS\n- Surface bits only. It uses RemoteFX if the client offers it and stream surface bits; otherwise NSCodec (test_peer_draw_background, :234-320).\n- If the client offers neither, post-connect fails with \"Client doesn't support RemoteFX or NSCodec\" (:367-370).\n- There is no rdpgfx (so the session never logs \"graphics: GPU pipeline\"), no bitmap updates (planar or interleaved) and no H.264.\n- The desktop is filled with 0xA0 grey (memset, :271). Frames are wrapped in SurfaceFrameMarker. Compression is set to RDP8 at activation (:802-846).\n\nRESOLUTION\n- With SAMPLE_SERVER_USE_CLIENT_RESOLUTION=1 it takes the client's DesktopWidth and DesktopHeight.\n- There is no disp channel, so no dynamic resize.\n- Pressing scancode 'g' toggles 800x600 and 1024x768 through update->DesktopResize. That calls rdp_server_reactivate (Deactivate All, then a new Demand Active; connection.c:2054), so it is the only server-initiated deactivate/reactivate path.\n\nINPUT ECHO (:848-1021)\n- Handlers log keyboard, unicode, mouse, extended mouse (XBUTTON), relative mouse (HasRelativeMouseEvent TRUE; the position is a static shared by all peers) and synchronize events (the lock flags).\n- Mouse, extended and relative events draw test_icon.bmp at (x+10, y). This is a pixel echo: test-server.sh checks the icon at (20,10).\n- Key actions:\n  - 'x' calls client->Close (peer.c:1209: Deactivate All, error info only if SupportErrorInfoPdu with errorInfo 0, so not a logoff, then the MCS disconnect ultimatum).\n  - 'r' toggles audin open.\n  - 'i' toggles ainput open.\n  - 'c' writes \"test2\" on the rdpdbg channel, if the client joined it.\n  - 's' does nothing.\n- SuppressOutput and RefreshRect are only logged.\n- It sends no pointer PDUs (no PointerNew, Cached or System).\n\nAUDIO AND OTHER CHANNELS\n- rdpsnd: only if the client joined the rdpsnd channel (Initialize with its own thread, the server's format list). It logs \"RDPSND Activated\" at debug level and never sends samples, so nothing plays. The client backend still loads (G8 passes), but the client's \"audio: ... buffer up to N ms\" lines never come.\n- audin: the dynamic channel opens only after 'r' once drdynvc is READY (:1290-1310). Each data packet logs WARN \"not implemented\" and debug \"receive N bytes\".\n- ainput: opens after 'i'.\n- encomsp: starts only if the client joins that static channel.\n\nNOT IMPLEMENTED: cliprdr, rdpdr (drives, printers, smart cards), rail, rdpgfx, disp, the mouse cursor channel, location, rdpecam, urbdrc, echo, server redirection, the auto-reconnect cookie (no Save Session Info), a logoff error info, and UDP multitransport.\n\nOTHER BEHAVIOUR\n- One thread per peer, so several clients work at once (U20, two tabs, passes).\n- `--pcap=rfx_test.pcap` with `--fast` replays a recorded RemoteFX session (hook_peer_write_pdu). It is fragile: the client must use the recording's configuration.\n\nARGUMENTS (main, :1460-1510): --port=, --cert=, --key= (defaults server.crt and server.key in the working directory), --local-only (a Unix socket in temp), --pcap=, --fast.\n\nHOW THE RUNNER STARTS IT (crates/livetest/src/testserver.rs)\n- Binary: ~/.cache/rustytsc/test-server/server/Sample/sfreerdp-server. If it's missing, the runner runs `scripts/test-server.sh --build-only` first.\n- Working directory: vendor/FreeRDP/server/Sample, so the server finds test_icon.bmp; it ends the connection without it.\n- Arguments: `--port=33890 --cert=<abs local/livetest/test-server/server.crt> --key=<abs \u2026/server.key>`.\n- The certificate comes from rdpfile::sign::self_signed(\"127.0.0.1\"). The runner passes its SHA-256 as --cert-fingerprint. For launcher cases it writes the PEM to local/livetest/launcher-config/freerdp/server/127.0.0.1_33890.pem instead, unless certificate_question.\n- stdout and stderr go to local/livetest/test-server.log. It runs with PR_SET_PDEATHSIG SIGTERM, and the runner waits up to 10 s for the TCP accept.\n- Account rustytsc-test, password test-server. One server serves the whole run.\n- scripts/test-server.sh starts the same binary with an openssl certificate under `timeout 90`, logging to $W/server.log. It drives the session with hostprobe.\n\nWHAT A TEST CAN READ TODAY. WLog defaults to WARN and testserver.rs sets no WLOG_LEVEL, so test-server.log holds only:\n- WEBP, PNG and JPEG \"not supported\" warnings;\n- audin and ainput \"not implemented\" (usable as proof that microphone data arrived);\n- transport errors at disconnect.\n\nWith WLOG_LEVEL=DEBUG, or WLOG_FILTER for the tag com.freerdp.server.sample, it would also log:\n- \"We've got a client \u2026\" and \"Client \u2026 is activated (osMajorType \u2026)\";\n- \"wants to login automatically as D\\U\" and \"Client requested desktop: WxHxBPP\";\n- \"Using RemoteFX codec\" or \"Using NSCodec\";\n- every keyboard event (flags, scancode), unicode, mouse, extended, relative and synchronize event;\n- refresh rects, \"Client minimized and suppress output.\" and \"Client restore output\";\n- \"RDPSND Activated\", audin \"receive N bytes\", and \"Client \u2026 disconnected.\"\n\nCASE MAP (all 127 cases; my classification from cases.toml and the code)\n- T0, 26 cases: automatic already and need no host. A small unattended mode in the runner plus the headless environment would run them with nobody there:\n  - A3, A4, A5, A17, A18, A19, A20, A21, A22 (--version, needs no host even though it isn't marked test_server), A25 (an unlocked throwaway keyring, so no prompt), A26, A27, A28;\n  - B1, G2, G7, G8, H1, H2, H3, H6, H7, S1, S2, U21, U22.\n  - The last live runs passed all of these except A29.\n- T0 by setting test_server = true, nothing else, 2 cases: L2 (its log note comes from the configuration; devices.rs:168) and H8 (its UDP check proves nothing on the Sample).\n- T1, 44 cases: the Sample server as it is, plus harness drivers (vk/vp/swaymsg/grim, the server's debug log, small vk and vp changes):\n  - A13, A15 (partial), A23, A29 (busctl Lock, then typing the password into gcr-prompter with vk);\n  - B3, B4, B5 (partial: sway can't minimize), B6, B7, B9;\n  - C1 (compare with `swaymsg -t get_outputs`), C2, C3, C4, C5 (these need the GPU renderer on llvmpipe), C6 (log only; a real resize needs disp);\n  - D4 and D9 (the RFX/NSC path, grey plus icon only);\n  - E1 (scancodes only), E2, E3, E4, E5, E6;\n  - G6 ('r' key, then PipeWire);\n  - U1, U2, U3, U4, U5, U7, U9, U10 (partial), U11 (partial, with a fake xdg-open), U12 (partial), U13, U14, U15, U16 (partial; U16 needs llvmpipe), U18, U19, U20, U23, U24.\n- T2, 29 cases: need our own small server built on libfreerdp-server3 (or shadow for graphics and NLA):\n  - A1 (rdpgfx), A2 (NLA with a SAM file), A6 (log the console flag), A7 (NLA with restricted admin);\n  - A9, A10, I1, I2 (rdpdr);\n  - A11, F1, F2, F3, F4, F5, F6, U17 (cliprdr);\n  - A14 (logoff error info);\n  - A24 (rdpsnd, cliprdr and rdpdr after a reconnect);\n  - B2 (disp);\n  - D1 (rdpgfx, partial), D3 (rdpgfx with AVC420; needs an H.264 encoder);\n  - D7 and E7 (pointer PDUs and the mouse cursor channel);\n  - G1, G3, G4, G5 (rdpsnd sending samples, captured with pw-record);\n  - H4 (gfx, plus the system-FreeRDP build);\n  - L4 (location).\n- T3, 4 cases: possible but costly. J1 (rdpdr printer, a print job and cups-pdf), K1 and K10 (a fake RemoteApp server through rail and window orders), L1 (v4l2loopback plus rdpecam).\n- Live only, 22 cases:\n  - A8 (remote guard needs Kerberos), A12 (gateway), A16 and H5 (UDP);\n  - B8 (GNOME decorations), B10 (needs a shell and taskbar);\n  - D2 (VA-API or NVDEC), D5, D6, D8;\n  - K2-K9 and K11 (judging real Notepad windows);\n  - L3 (a real USB device);\n  - U6 and U8 (the dialogs' look).\n- Total: 28 unattended almost at once, about 72 with harness work on the Sample, about 101 with our own server, and about 22 that stay live.\n- Cases marked automatic that still need a person today: U2 (consent dialog clicks), U4 (Cancel), U5 (OK), A29 (lock, then unlock prompt), A25 (only if the keyring asks for a new password), C3 and C4 (monitor choice through ask()).",
 "other_servers": "1. OUR OWN SMALL SERVER AGAINST libfreerdp-server3. This is the best next step and needs no change to vendor/.\n\nThe already-built ~/.cache/rustytsc/test-server/server/common/libfreerdp-server3.so exports the server contexts for: cliprdr, rdpdr, rail (plus rail_server_handle_messages), rdpgfx (plus handle_messages and the event handle), disp, rdpsnd, audin, echo, rdpei, ainput, encomsp, remdesk, location, telemetry, mouse_cursor (rdpemsc), cam_dev_enum and camera_device (rdpecam).\n\nNot built: the drive, printer, serial, parallel, smartcard, urbdrc, video and geometry server channels. Drives and printers go through the rdpdr server anyway; there is no video redirection server.\n\nHow to build it: copy sfreerdp.c's peer loop (Apache-2.0) into, for example, tests/testserver/rt-server.c. Link it with FreeRDP-ServerConfig.cmake from the build tree (server/FreeRDP-ServerConfig.cmake exists), or plain gcc with -I vendor/FreeRDP/include, the build's include directory, and -lfreerdp-server3 -lfreerdp3 -lwinpr3. Add a control channel (stdin or a FIFO) so tests can trigger server actions, and log one line per event.\n\nEffort per piece:\n- (a) NLA: FreeRDP_NlaSecurity=TRUE plus FreeRDP_NtlmSamFile (credssp_auth.c:1038) and RestrictedAdminModeSupported (nla.c). Small, ~40 lines. Unlocks A2 (wrong-first), A7, and real credential checks for A25-A29. RemoteCredentialGuard needs Kerberos, so A8 stays live.\n- (b) Logoff: set the rdp errorInfo to ERRINFO_LOGOFF_BY_USER before client->Close (peer.c:1240-1256). Small. Unlocks A14, and K1's logoff part.\n- (c) Log ConsoleSession, AutoLogon and the client's monitor data at post-connect. Small. Unlocks A6, and checks C2-C4 against what the server saw.\n- (d) cliprdr: capabilities, monitor ready, echo the client's format list, request the data and log it (hash and size); serve text, CF_DIB, HTML/RTF registered formats, and FileGroupDescriptorW plus file contents. Small to medium for text and images, medium for files. Unlocks F1-F6, A11, U17 and part of A24.\n- (e) rdpdr: server announce, client capabilities, device list announce logged as \"drive NAME\", \"printer NAME\"; optionally open and read one file. Medium. Unlocks A9, A10, I1, I2, and J1 later.\n- (f) disp: on a monitor layout, log it and do an RFX reset plus DesktopResize, or a gfx ResetGraphics. Small, ~80 lines. Unlocks B2 and the full C6.\n- (g) rdpsnd: SendSamples with a sine wave at the negotiated format on a timer thread. Small. Unlocks G1, G3, G4, G5 and A24. Verify with pw-record from a null sink's monitor.\n- (h) rdpgfx: CapsAdvertise then CapsConfirm, ResetGraphics, CreateSurface, MapSurfaceToOutput, StartFrame, SurfaceCommand (planar, progressive), EndFrame, and handling FrameAcknowledge. Medium to large, about 400 lines; shadow_client.c and shadow_rdpgfx.c are working references. Unlocks A1, D1 and H4.\n  - AVC420 needs an encoder: the test-server build has WITH_FFMPEG=OFF. With it on, h264_context_new(TRUE) encodes through avcodec_find_encoder(AV_CODEC_ID_H264) (h264_ffmpeg.c:1476), which is libx264 in Ubuntu's libavcodec (libx264.so.165 is installed; openh264 isn't). Unlocks D3 and AVC444 negotiation; GPU decoding (D2) stays live.\n- (i) mouse_cursor_server_context plus pointer PDUs (PointerNew, Cached, System null to hide). Small. Unlocks E7 and D7.\n- (j) location_server_context: log the position. Small. Unlocks L4.\n- (k) client->SendServerRedirection (peer.c:1499). Small. Would cover redirection, which no case tests today.\n- (l) A RemoteApp fake: rail handshake and exec result, plus server-side window orders (update_send_window_create, update.c:2970) and per-window surfaces. Large. Unlocks K1 and K10; K2-K9 are mostly visual.\n- (m) The auto-reconnect cookie through Save Session Info. Small. Makes A15/A24 reconnects realistic.\n\nImpossible with FreeRDP:\n- UDP: libfreerdp/core/rdpudp.c is client-only, and multitransport.c's server side only sends the request. H5 and A16 stay live.\n- There is no RD Gateway server, so A12 stays live.\n\n2. SHADOW SERVER (server/shadow, freerdp-shadow-cli)\n- On Linux the only real subsystem is X11 (shadow/CMakeLists.txt:111-121). WITH_SHADOW_SUBSYSTEM=OFF builds the Sample subsystem, which is all \"TODO: Implement\" stubs with a zero-size screen (Sample/sample_shadow.c:81-135), so it's useless.\n- Channels (shadow_channels.c): encomsp, remdesk, rdpsnd (negotiation only; X11 has no audio source), audin and rdpgfx, plus the classic RFX, NSC, planar and interleaved paths.\n- rdpgfx codecs: progressive, RemoteFX, planar, AVC420/AVC444/v2 when an H.264 encoder is compiled in, and AV1 (/gfx-av1).\n- No cliprdr, rdpdr, rail or disp, so the client can't resize the desktop.\n- Authentication: /sec:nla with /sam-file, /restricted-admin, /remote-guard, /auth (PAM if found), /may-interact, /port, /log-level.\n- It needs an X server: Xvfb isn't installed (apt xvfb; CI too). Xwayland is installed but rootless, and a rootless root window can't be captured.\n- XTest dev isn't installed (pkg-config xtst: no), so it builds without WITH_XTEST and can't inject input until libxtst-dev is installed. x11, xext, xdamage, xfixes, xinerama and xrandr dev libraries are present.\n- Something must draw on X: a tiny Xlib program.\n- Effort small to medium, with no server code to write. Unlocks the gfx and NLA logs (A1, D1, H4, A2, A7, D3 with -DWITH_FFMPEG=ON), but the picture comes from an X root, not a controllable desktop.\n\n3. PROXY (server/proxy, freerdp-proxy)\n- A man-in-the-middle RDP proxy that needs a backend server (the Sample or ours). Modules: bitmap-filter, demo, dyn-channel-dump.\n- Useful only to dump the client's dynamic channel PDUs, or to block or pass channels by config to test how the client reacts. Small (WITH_PROXY plus an ini file). Low value.\n\n4. Server/Mac and server/Windows: not usable here.\n\nRECOMMENDATION: grow our own server in stages: a+b+c, then f+g, then d+e, then h. Fall back to shadow plus Xvfb only if a gfx check is needed before (h) exists.",
 "sway_harness": "WHAT EXISTS (tests/smoke/headless-sway.sh, sourced by scripts/{tabs,prefs,shortcut}-smoke.sh)\n- smoke_build_helpers: wayland-scanner plus gcc builds vk.c and vp.c. The wlr-virtual-pointer XML comes from the cargo registry, so the workspace must be built first.\n- smoke_start_sway: WLR_BACKENDS=headless, WLR_LIBINPUT_NO_DEVICES=1, WLR_RENDERER=pixman; `output HEADLESS-1 resolution 1600x1000`; `default_border none`; extra config from stdin. It exports WAYLAND_DISPLAY and SWAYSOCK.\n- Helpers: smoke_windows (titles from get_tree), smoke_window_x, click (vp, then sleep 1), shot (`grim -s 0.5`), and fixed tab-bar coordinates (BAR_Y=68, CAD_X, STATS_X).\n- vk.c: zwp_virtual_keyboard_v1 with a fixed \"pc+us\" keymap. Arguments: +CODE/-CODE (evdev), mMASK (depressed modifiers only), sMS (sleep). It can't set locked modifiers or choose a layout.\n- vp.c: zwlr_virtual_pointer_v1 absolute motion, then N clicks of one button (default 272). It can't press and release separately (so no drag), has no axis or wheel, and no relative motion.\n- tests/smoke/fake-sni-watcher.py: an org.kde.StatusNotifierWatcher on a private bus.\n- Scripts:\n  - tabs-smoke: fakesession, three tabs, ten steps, swaymsg, 17 checks.\n  - prefs-smoke: dbus-run-session, the SNI watcher, app.toml.\n  - shortcut-smoke: needs a real HOST and saved credentials; sway bindings touch marker files to show whether Alt+Tab and Super stayed local. It could point at the test server and read the server's scancode log instead.\n\nSWAY 1.11 HERE (Ubuntu 26.04)\n- Several outputs: WLR_HEADLESS_OUTPUTS=N at start, or `swaymsg create_output` (adds HEADLESS-n). /usr/bin/sway also contains `output <name> unplug` (\"Can only unplug outputs with headless\u2026\"), so hotplug in both directions is scriptable.\n- Per-output `mode`, `position` and `scale` (fractional; wp_fractional_scale_manager_v1, so the fractional-scale capability is yes).\n- From `swaymsg -t get_tree`: fullscreen_mode, focused, name/title, app_id, rect. Commands: `[title=\u2026] focus|fullscreen|floating enable|resize set W H|kill`.\n- zwp_keyboard_shortcuts_inhibit_manager_v1 (shortcut-smoke relies on it), pointer constraints plus relative pointer (pointer-lock capability), and wlr-data-control (wl-clipboard needs no focus).\n- Bindings can touch marker files to prove a key stayed local (E4, E5, U19).\n- Xwayland is lazy and rootless (sway.log: \"Initializing Xwayland (lazy=1)\").\n\nLIMITS\n- Pixman renderer with an shm allocator (sway.log: \"Creating pixman renderer\", \"Created shm allocator\", no DRM lease). No linux-dmabuf, so no dmabuf or zero-copy. No VA-API or NVDEC in CI. This machine's /dev/dri/renderD128 is vmwgfx, which the pixman sway doesn't offer to clients.\n- The session's GPU path (render.rs Gpu::new: eglGetDisplay on the wl_display, needs EGL_KHR_surfaceless_context and a GLES3 config) should fall back to Mesa's swrast/llvmpipe over wl_shm (Mesa 26.2 here, 24.x on ubuntu-24.04). This is NOT verified. Check that `rustytsc-session --capabilities` under the headless sway says \"gpu: yes (EGL/GLES on llvmpipe\u2026)\". Multi-monitor refuses without the GPU renderer (\"multi-monitor needs the GPU renderer\"), so C2-C5 and U16 depend on it; S1, S2, D4 and the hosted mode work with shm either way.\n- sway ignores minimize (B5, D6, K5).\n- It defaults to server-side decorations, so the client-side edge and corner resizing GNOME uses isn't the same (B8).\n- No taskbar, window switcher or panel (B10, K11). No portals (GlobalShortcuts or inhibit dialogs). No GNOME-specific scaling or themes. Whether sway 1.11 has xdg_toplevel_icon_manager_v1 is unknown: check with --capabilities (toplevel-icon).\n- A single seat and keymap: the us layout unless vk gets a layout argument.\n\nPIXELS: grim (whole output, `-g` region, `-t ppm|png`, `-s` scale). Python 3 has PIL 12.1 here but no numpy; ImageMagick compare is missing. Known Sample picture: background 0xA0A0A0 and test_icon.bmp at (pointer x+10, y). The session's test panel sits at the top right of its window during runner cases, so pixel checks must avoid it.\n\nCLIPBOARD: wl-copy and wl-paste are not installed (apt wl-clipboard). The session must have keyboard focus to own the selection; it does as the only window.\n\nD-BUS AND SERVICES\n- dbus-run-session (prefs-smoke uses it), busctl and gdbus are installed.\n- gnome-keyring-daemon 50: `--unlock --components=secrets` with the password on stdin and a throwaway XDG_DATA_HOME gives an unlocked login keyring with no prompt. /usr/libexec/gcr-prompter is D-Bus-activated as a window under sway, so vk can type the unlock password (A29). secret-tool is missing; libsecret-1-0 is present.\n- No notification daemon (dunst and mako missing; notify-send present). A fake org.freedesktop.Notifications in Python, like fake-sni-watcher.py, would catch the session's notify.rs notices (F6's FUSE notice).\n- Audio: pipewire 1.6.2, wireplumber, pipewire-pulse, pw-record/pw-cat/pw-play, wpctl and pw-cli are installed; pactl isn't. Run them in a private XDG_RUNTIME_DIR with a support.null-audio-sink (pw-cli create-node or a conf.d fragment). Capture with pw-record from the sink's monitor; use a virtual source for audin (G6).\n\nTHE APP ON THE BUS\n- The launcher is an adw::Application with id promptproto::APP_ID (io.github.hlalumiere.rustytsc) and HANDLES_COMMAND_LINE (main.rs:78-82). It is NON_UNIQUE under --new-instance, which the runner passes.\n- Its window actions (manager.rs tab-statistics and tab-scaling, window.rs open/save/save-as/save-directory/manager/preferences, session_window.rs statistics and scaling, app.rs minimize-to-tray, the app's appearance) are added to adw::ApplicationWindow. GtkApplication exports those as org.gtk.Actions at /io/github/hlalumiere/rustytsc/window/N, so `gdbus call \u2026 org.gtk.Actions.Activate` could replace menu clicks. Unverified for NON_UNIQUE instances; shared_instance avoids the question.",
 "observability": "SESSION LOG LINES (stderr, collected by the runner into local/livetest/logs/<id>.log or session-<group>.log)\n- \"signed in to the remote computer\" (app.rs:474; the runner's SIGNED_IN, main.rs:599).\n- \"rendering with EGL/GLES on <driver>\" (render.rs) and \"graphics: GPU pipeline, frames acknowledged once shown\" (freerdp/src/gfx.rs:387).\n- \"transport: TCP only (--tcp-only)\u2026\" and \"transport: reliable UDP tunnel ready\".\n- \"multi-monitor across N monitors\" or \"spanning across\", and \"monitors changed: \u2026\".\n- \"audio: <rate> Hz, N channel(s), buffer up to N ms, through \u2026\".\n- \"remoteapp: \u2026\", \"location: sent this computer's position\", \"mouse cursor channel: open\", \"usb: sharing \u2026\", \"cameras: sharing all\".\n- The trust summary: \"Requests access to:\", \"redirections from this file are off\", \"allowed from this file: [..]\".\n- Keyring lines (\"keyring: saved the credentials\u2026\", \"with the saved credentials\", \"keyring: not used (/public)\").\n- --test-drop lines: \"test: cut 1 TCP socket\", \"reconnecting: attempt 1 of 20\", \"reconnected\".\n- FreeRDP WLog through --log-level, --log-filter and --log-file (for example \"Loaded rustytsc backend for rdpsnd\", \"registered [    drive] device #1\").\n\n--debug TOPICS (flags.rs; RUSTYTSC_DEBUG adds topics; an untrusted file can't set them, see S2)\n- audio\n- clip (\"clipboard: \u2026\")\n- cursor (\"cursor: N s: new id: sent WxH\u2026\", \"show\", \"the server hides the pointer\", \"the server's default pointer\")\n- frames\n- host (records the host-socket stream)\n- rail (22 sites)\n- stats (\"stats: \u2026\" overlay lines)\n- window\n\nTEST SWITCHES (cli.rs:223-545). There is no RUSTYTSC_TEST_FD any more: it became --test-fd (docs/archive/STATUS-M4-M5.md:184; STATUS-REVIEWS.md:26).\n- --credentials-fd=N (user\\npassword).\n- --test-fd=R,W: the panelproto test panel. The runner sends Case, Checks, Hide and Close; the panel answers Done and Verdict(p/f/s/r). Close disconnects; there is no input injection.\n- --test-drop=tcp:S|udp:S (testdrop.rs).\n- --cert-fingerprint=sha256:\u2026, --connect-untrusted, --trust-file.\n- --check: prints the summary and doesn't connect. --forget.\n- --capabilities prints \"capability NAME: yes|no (why)\" for gpu, decode-cuda, decode-vaapi, shortcut-inhibit, pointer-lock, fractional-scale, monitors, bare-metal, toplevel-icon and desktop-entry (app/caps.rs).\n- /l (monitors), --list-devices, --version.\n- --host-fd plus --host-tab (hostproto), and --prompt-fd (promptproto, the launcher's dialogs).\n\nhostproto (crates/hostproto/src/lib.rs). A complete GTK-free host interface, though even hosted mode connects to a Wayland display (main.rs:200).\n- To the session: Size, Focus, Key, Pointer, Button, Axis(value120), Relative, Touch, Tablet, Release, ClipOffer/ClipRequest/ClipData/ClipFailed, Detach(Fullscreen{monitors}|Window), Attach, Scaling, Stats, SendKeys(CtrlAltDel|AltTab|Win|PrintScreen), Disconnect, Monitor{next}.\n- To the app: Hello, Buffers (shm or dmabuf file descriptors), Frame (pool, buffer, damage), Cursor, CursorNamed, CursorHidden, Overlay, TestPanel, Clip*, Title, WantRelativePointer, Detached, Attached, WantAttach, Monitor, Scaling, Shortcuts.\n- hostprobe (crates/hostproto/examples/hostprobe.rs) uses only Size (twice), Release and one Pointer (10,10) after the first picture. It prints \"sent size\", \"pool N: \u2026 WxH\", \"frames: N, \u2026\", \"last picture WxH: X % not black\", and dumps --ppm.\n- fakesession (crates/launcher/examples/fakesession.rs) stands in for the session: a solid colour per connection, and it logs \"fake NAME: MESSAGE\" for every app message.\n\nLAUNCHER LOG LINES (with --session-output=inherit the session's lines join them)\n- \"session N: connected\", \"asks about a certificate\", \"asks for credentials (an account)\", \"asks before connecting an untrusted file\", \"ended: \u2026\", \"exited (signal 9)\".\n- \"error shown: \u2026\", \"host: the app went away; the session moves to a window of its own\".\n- \"tab: \u2026\", \"manager: closing with N tab(s) open asks first\", \"manager: closing answered: cancel|windows|disconnect\".\n- \"preferences: the directory's password is set/removed\", \"directory: locked/unlocked\".\n- \"consent: not asking\", \"consent: won't ask again\", \"not connecting (the file wasn't accepted)\".\n- \"rustytsc: a later start handed over: \u2026\" (main.rs:110), and \"N connection(s) added.\" (--import).\n\nEXIT CODES\n- Session: 0 ok, 1 connection or runtime failure (main.rs:416), 2 usage (main.rs:98-111).\n- Launcher: 0, 1 (FAILURE), 2 (bad arguments).\n- The runner's exit key accepts zero, nonzero or any.\n\nFILES WRITTEN\n- $XDG_CONFIG_HOME/rustytsc/consent (session remembered.rs).\n- The launcher's app.toml, appearance, recent, Default.rdp, saved-files and mastodon-server (launcher store.rs, prefs.rs, share.rs, appearance.rs).\n- $XDG_STATE_HOME/rustytsc/logs (the sessions' logs under the launcher).\n- $XDG_RUNTIME_DIR/rustytsc (connection files handed to sessions).\n- $XDG_DATA_HOME/rustytsc/connections.rtd (the directory; its keyring slot through libsecret).\n- FreeRDP's certificate store, $XDG_CONFIG_HOME/freerdp/server/<host>_<port>.pem.\n- Secret Service items with a server or gateway attribute.\n- Runner: local/livetest/{logs/*.log, test-server.log, test-server/server.{crt,key}, results-*.{json,md}, state.json, launcher-config/, directory-data/} and the published docs/live-results/<stamp>.{md,json}.\n\nD-BUS\n- The session calls org.freedesktop.Notifications (notify.rs) and the Secret Service (libsecret, loaded at run time).\n- The launcher registers with org.kde.StatusNotifierWatcher as an org.kde.StatusNotifierItem (tray.rs).\n- The GApplication io.github.hlalumiere.rustytsc exports its org.gtk.Actions.\n\nRUNNER BEHAVIOUR THAT MATTERS FOR UNATTENDED USE (crates/livetest/src/main.rs)\n- ask() needs /dev/tty, but is called only for the host and account (when a chosen case needs a host), the monitor choice (needs_monitors), non-automatic verdicts and notes.\n- say() writes to /dev/tty and does nothing without one.\n- capabilities() and monitor_list() start the session (they need WAYLAND_DISPLAY).\n- So a run of only automatic cases needing no host already never asks. But it exits 0 whatever fails (run() returns Ok), and it always writes docs/live-results.\n- Automatic waiting (wait_for_lines): SIGNED_IN plus every require_log line, then 3 s more, or the session's end, or 120 s.\n- kill=app|session sends SIGKILL after \"session 1: connected\".\n- answers= gives the session a pty and logs \"tty:\" lines.\n- checks(): require_log, forbid_log, ERROR lines (allow_errors), exit.\n- A unit test keeps docs/LIVE-TEST-GROUPS.md in step with cases.toml, so moving cases out needs both updated.",
 "installed": "Checked with `command -v`, pkg-config and dpkg on this machine (Ubuntu 26.04 packages).\n\nPRESENT\n- Wayland and pictures: sway 1.11 (/usr/bin/sway), swaymsg, grim 1.4.0, Xwayland 24.1.10.\n- D-Bus: dbus-run-session, busctl, gdbus.\n- Keyring and notifications: gnome-keyring-daemon 50.0, /usr/libexec/gcr-prompter (and gcr4-ssh-askpass), notify-send, libsecret-1-0.\n- Audio: pipewire 1.6.2, wireplumber 0.5.13, pipewire-pulse, pw-cat, pw-record, pw-play, wpctl, pw-cli, pw-loopback.\n- Tools: python3 with gi and PIL 12.1.1, jq, openssl, gcc, clang, cmake, pkg-config, wayland-scanner, lpstat, cupsd.\n- Development libraries (pkg-config): x11, xext, xdamage, xfixes, xinerama, xrandr, libavcodec 62.11 (with libx264.so.165, so software H.264 encoding works), gtk4 4.22.4, libpipewire-0.3 1.6.2, libpulse 17.0, fuse3, cups.\n- Mesa: libegl-mesa0 26.2.4 (llvmpipe available). /dev/dri/card0 and renderD128 are vmwgfx; the pixman sway doesn't use them.\n- The test server is already built: ~/.cache/rustytsc/test-server/server/Sample/sfreerdp-server, plus libfreerdp-server3.so with the server channels listed above.\n\nMISSING\n- wl-copy and wl-paste (apt wl-clipboard).\n- pactl (pulseaudio-utils), parecord, pulseaudio.\n- dbus-launch, secret-tool (libsecret-tools).\n- Xvfb and xvfb-run (xvfb), weston, cage.\n- ffmpeg (the command line; the libraries are present).\n- ImageMagick (compare, magick, convert), numpy.\n- wtype, ydotool, xdotool, wlr-randr.\n- Notification daemons (dunst, mako).\n- openh264 and xtst development files.\n- The v4l2loopback module.",
 "ci": "TODAY: .github/workflows/ci.yml runs on GitHub-hosted ubuntu-24.04 (no GPU, no /dev/dri, sudo apt available, 60-minute timeout per job).\n- test job: apt $APT_PACKAGES (the build dependencies only; a comment says it leaves out the smoke tests' compositor), then `cargo build --workspace --all-targets --locked` into ./target (so hostprobe, fakesession and forgetdir get built), `cargo test --workspace`, and clippy.\n- Other jobs: audit, the deb, deb-install in a clean ubuntu:24.04 container (runs --version), rpm on Fedora, flatpak in the gnome-51 image, and release.\n- Nothing runs scripts/test-server.sh, the *-smoke.sh scripts or livetest.\n\nWHAT A SMOKE JOB WOULD NEED (all from ubuntu-24.04 apt)\n- Packages: sway (1.9 there), grim, wl-clipboard, pipewire, pipewire-pulse, wireplumber, gnome-keyring, libsecret-tools, dbus, python3-pil, xvfb (only for shadow), plus ninja-build and cmake (already in the list) for the test server.\n- XDG_RUNTIME_DIR isn't set on runners: create a private 0700 directory.\n- Run everything under dbus-run-session with gnome-keyring-daemon --unlock and a null PipeWire sink.\n- Set CARGO_TARGET_DIR=$GITHUB_WORKSPACE/target: livetest's binary() and the smoke scripts default to ~/.cache/rustytsc/target, but both honour CARGO_TARGET_DIR.\n- testserver.rs hard-codes ~/.cache/rustytsc/test-server. Cache that directory with actions/cache keyed on vendor/FreeRDP's commit: it's a separate FreeRDP server build of a few minutes, while the job's own cold FreeRDP build takes about 10.\n- Rendering: llvmpipe only. Mesa 24 should give EGL over wl_shm on the pixman sway (verify with --capabilities in the job). The shm renderer works regardless.\n\nSWAY 1.9 ON 24.04: create_output exists. Whether `output \u2026 unplug` exists there must be checked; it's in 1.11 here. If it's missing, use WLR_HEADLESS_OUTPUTS at start and `output X disable/enable` for hotplug, or run the job in a newer container (Ubuntu 26.04 or Fedora). The launcher builds against GTK 4.14 and libadwaita 1.5 there; STATUS.md notes the option-page layout differed with libadwaita 1.9, so pixel or coordinate checks must allow for that.\n\nWHAT CI COULD RUN\n- scripts/test-server.sh. Needs a headless sway, because even --host-fd sessions connect to Wayland (main.rs:200).\n- tabs-smoke and prefs-smoke (fakesession, no network).\n- An unattended livetest of the T0 cases: 26, plus L2 and H8 once flipped.\n- Later the T1 drivers, and our own server's cases.\n\nWHAT CI CAN'T DO: GPU decoding (D2, D8), the CPU budget (D5, noisy shared vCPUs), USB and cameras without kernel modules (L1, L3), and anything needing Windows, a gateway or UDP (A8, A12, A16, H5, the K cases). Results must not be written to docs/live-results in CI; that needs a runner flag.",
 "cheap_additions": [
  {
   "name": "Unattended runner mode",
   "what": "New `livetest run --unattended` mode (main.rs). It selects only cases that are automatic and need no host. Anything that would call ask() becomes a skip or failure, not a prompt. It doesn't write docs/live-results (or writes them to a directory it's given) and exits nonzero if any case fails. Monitor ids come from an environment variable, not ask(). A JUnit or JSON summary is optional.",
   "effort": "S",
   "unlocks": "T0: A3 A4 A5 A17 A18 A19 A20 A21 A22 A25 A26 A27 A28 B1 G2 G7 G8 H1 H2 H3 H6 H7 S1 S2 U21 U22 (26), plus L2 and H8 once marked test_server = true"
  },
  {
   "name": "Headless environment wrapper",
   "what": "tests/smoke/headless-env.sh: dbus-run-session with throwaway HOME and XDG_* directories and a private XDG_RUNTIME_DIR; gnome-keyring-daemon --unlock --components=secrets; pipewire, wireplumber and pipewire-pulse with a null sink and a virtual source; the headless sway from headless-sway.sh, with an optional WLR_HEADLESS_OUTPUTS and output scale. Then it runs the command it's given.",
   "effort": "S",
   "unlocks": "Every automated case. Makes A25-A27 prompt-free and gives G6 a microphone."
  },
  {
   "name": "Test server debug log and server-log checks",
   "what": "Set WLOG_LEVEL=DEBUG (or a filter for com.freerdp.server.sample) when testserver.rs starts the server. Add case keys require_server_log and forbid_server_log, checked against test-server.log from the case's start.",
   "effort": "S",
   "unlocks": "Keyboard scancodes, synchronize (lock) flags, mouse, wheel, XBUTTON and relative events, the requested desktop size, suppress output, RDPSND activation, audin bytes: E1 E2 E3 E4 E5 E6 G6 B3 A15"
  },
  {
   "name": "Per-case drive and check hooks",
   "what": "A `drive = [\"script args\"]` case key the runner runs after sign-in. It gets WAYLAND_DISPLAY, SWAYSOCK, the session's pid and log and the server log, and can call vk, vp, swaymsg, grim, wl-copy or busctl. An optional `check` script's exit status becomes a named check. Reuse the coordinates in headless-sway.sh.",
   "effort": "M",
   "unlocks": "Most T1 cases: A13 A23 A29 B4 B5 B6 B7 B9 C1-C6 D4 D9 E1-E6 G6 U1-U5 U7 U9-U16 U18-U20 U23 U24"
  },
  {
   "name": "vk and vp extensions",
   "what": "vp.c: separate press and release, drag (press, motion, release), axis and axis_discrete (vertical and horizontal wheel), relative motion, buttons 273, 274, 275 and 276. vk.c: locked and latched modifiers (Caps and Num Lock) and a choice of xkb layout. About 40 lines each.",
   "effort": "S",
   "unlocks": "E2 E3 E6, B5 (dragging the bar), U10 (dragging into a group), B8/K-case dragging later"
  },
  {
   "name": "Pixel-check helper",
   "what": "A Python helper using PIL, or plain PPM from `grim -t ppm`: region is or isn't the background (0xA0 grey), colour at a point, the icon at the pointer plus 10, not black, the bar present or absent in the top band, 1:1 sharpness at a fractional scale. It must avoid the test panel at the top right.",
   "effort": "S",
   "unlocks": "B4 B6 B9 D4 D9 A23 U14 U15 U20, the visual half of C2 and C5"
  },
  {
   "name": "Multi-output and hotplug in the harness",
   "what": "Start sway with WLR_HEADLESS_OUTPUTS=2 or 3 (or create_output), set positions and scales with swaymsg, and pass the chosen monitors to the runner without asking. Hotplug with `output HEADLESS-n unplug` and create_output. First confirm the GPU (llvmpipe) renderer comes up, because multi-monitor needs it.",
   "effort": "S",
   "unlocks": "C1 C2 C3 C4 C5 C6 U16 B9"
  },
  {
   "name": "Fake desktop services",
   "what": "wl-clipboard from apt. A Python fake for org.freedesktop.Notifications that logs each notification, like fake-sni-watcher.py. An xdg-open/BROWSER shim on PATH that logs URLs instead of opening them.",
   "effort": "S",
   "unlocks": "U8 (the project link), U11 (share URLs), F6's FUSE notice, the local half of F1-F6 and U17"
  },
  {
   "name": "Own test server, stage 1 (NLA, logoff, flags)",
   "what": "tests/testserver/rt-server.c built against ~/.cache/rustytsc/test-server/libfreerdp-server3, starting from sfreerdp.c's skeleton. NLA with FreeRDP_NtlmSamFile; restricted-admin support; a logoff through ERRINFO_LOGOFF_BY_USER plus Close, triggered from stdin or a FIFO; log ConsoleSession and the client's monitor data. Built by scripts/test-server.sh.",
   "effort": "S",
   "unlocks": "A2 A6 A7 A14, and real credential checks for A25-A29"
  },
  {
   "name": "Own test server, stage 2 (cliprdr, rdpdr, disp, rdpsnd, location, cursor)",
   "what": "cliprdr: echo format lists, log the data, serve text, DIB, HTML, RTF and files. rdpdr: log the device announce and read one file. disp: log the layout and resize. rdpsnd: a sine wave through SendSamples. location: log the position. Mouse cursor channel plus pointer PDUs (hide, new). Each is about 80-250 lines of C on contexts already in libfreerdp-server3.so.",
   "effort": "M",
   "unlocks": "F1-F6 A11 U17 (cliprdr); A9 A10 I1 I2 (rdpdr); B2 and the full C6 (disp); G1 G3 G4 G5 A24 (rdpsnd); L4; E7 D7"
  },
  {
   "name": "Own test server, stage 3 (rdpgfx)",
   "what": "Graphics pipeline: caps confirm, reset, surface, map, planar and progressive frames, frame acknowledgement, modelled on shadow_client.c and shadow_rdpgfx.c. AVC420 needs the test-server build with -DWITH_FFMPEG=ON: libavcodec's default H.264 encoder is libx264 on Ubuntu. A faster alternative: freerdp-shadow-cli on Xvfb with /sec:nla /sam-file (also needs libxtst-dev for input).",
   "effort": "L",
   "unlocks": "A1 D1 H4 D3 (and AVC444 negotiation checks; D2's GPU decoding stays live)"
  },
  {
   "name": "Scriptable host driver",
   "what": "Grow hostprobe into a driver reading a script: send Key, Pointer, Button, Axis, Relative, Clip*, SendKeys, Stats, Scaling and Detach/Attach; assert on Title, Cursor, CursorHidden, ClipData, Overlay and WantRelativePointer. It tests the tab-mode protocol with no GTK, though a Wayland display is still needed.",
   "effort": "M",
   "unlocks": "Protocol-level versions of E1 E3 E6 E7 B7, the tab half of U14, U17 and U19, and F1-F6 against stage 2"
  },
  {
   "name": "Seed state for dependent cases",
   "what": "Let the runner (or the drive hook) pre-write the consent file or pre-save credentials so a case doesn't need an interactive predecessor, and run A29's keyring Lock through busctl itself.",
   "effort": "S",
   "unlocks": "U3 without U2's clicks; A26, A27 and A29 alone"
  },
  {
   "name": "CI smoke job",
   "what": "A new job on ubuntu-24.04: apt sway, grim, wl-clipboard, pipewire, wireplumber, pipewire-pulse, gnome-keyring and python3-pil; cache ~/.cache/rustytsc/test-server; CARGO_TARGET_DIR=target. Run scripts/test-server.sh, tabs-smoke, prefs-smoke and `livetest run --unattended` inside the headless wrapper, and upload the logs and pictures on failure.",
   "effort": "M",
   "unlocks": "Running the T0 cases now, then T1 and T2, on every push"
  }
 ]
}
```