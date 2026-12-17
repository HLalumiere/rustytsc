# Status archive: reviews and audits

Moved out of [STATUS.md](../STATUS.md) on 2026-12-17, as written then (finished work; links and section names inside are as they were). Current work is in STATUS.md.

## Security review (2026-11-30), all findings fixed
1. **Parser differential (high):** FreeRDP's raw `.rdp` parser read keys, types and integers differently from `rdpfile` (leading spaces, `S:`, `0x0`/`0junk`). A crafted file showed `good.example` at authentication level 2 but connected to `evil.example` at level 0 (no certificate check). Now FreeRDP only gets `RdpFile::canonical_text()`, and `rdpfile` parses integers strictly (decimal i32, `i` entries only). There is a regression test with the exact file.
2. **Callback data race (high):** FreeRDP calls `EndPaint`/`DesktopResize` from its dynamic-channel thread and `SetKeyboardIndicators` from the session thread, at the same time. The handler and damage list are now behind mutexes and the disconnect flag is atomic. The `Handler` docs say which thread calls what.
3. **Untrusted `.rdp` files (medium):** `rdpfile::trust::{assess, restrict}` and `FileTrust` in `apply_rdp_file`. An untrusted file only gets the redirections the user allows, every other one is explicitly off, and level 0 becomes 2. The consent UI itself is M6 work. Signatures are still not verified, so signed files are treated as unsigned.
4. **FreeRDP CLI prompts (medium):** gateway consent, smart card choice and logon errors go through new `Handler` methods, with defaults that fail closed. `GetAccessToken` is unset (it's variadic in C, and FreeRDP's versions prompt on stdin), so AAD sign-in fails cleanly until M5.
5. Hex decoding panicked on non-ASCII `b:` values. 6. Passwords weren't wiped: `Credentials` now zeroizes on drop and redacts `Debug`, and temporary C copies are zeroed. 7. Framebuffer vs desktop coordinates: documented on `InputEvent`, plus `Layout::to_framebuffer` / `framebuffer_rect`. 8. Connect hooks now go through `rdpClientContext`, so FreeRDP's common wrappers run. 9. Mixed line endings round-trip exactly. 10. `layout::build` rejects duplicate output ids.
- Live re-test after the fixes, against the same host: the assessment listed Clipboard, Printers, Smart cards and Security keys, all kept off (untrusted). The session connected, 106 frame updates arrived on a 5120×1440 two-monitor desktop, and it disconnected cleanly.
- Checked and fine: certificate decisions fail closed (also on panic), no unwinding into C, abort-during-connect can't use a freed context, no secrets or captures in git history.
- Correction: FreeRDP's "host key has changed" banner on the first connection is printed by its *new*-certificate path (`tls.c`, `match == 1`). Our callback correctly got `VerifyCertificateEx`, with the mismatch flag set.

## Full security audit (2026-12-02)
**Scope:**
- All of our code, with every `unsafe` block and FFI callback.
- What reaches FreeRDP from an `.rdp` file, including FreeRDP's own key list and its Azure (ARM) keys.
- The server-fed paths: graphics pipeline, codecs into staging, H.264 combine, cursors, clipboard text, images and files, audio, drives.
- The certificate and credential flow, signed-file verification, temporary files, and the descriptors the test runner hands down.
- FreeRDP's reliable UDP client (`rdpudp.c`, `rdpemt.c`, `multitransport.c`), the build options, the scripts, and the tracked tree and git history.

**Fixed:**
1. **The credentials prompt didn't say where the password goes (medium).** The host comes from a possibly untrusted file, or from a server redirection, so a password could be typed for an unexpected host. `AuthRequest` now carries `host`: the gateway for gateway sign-in, else the remote computer. The prompt shows it, cleaned (67f3db1).
2. **A password stayed in freed memory (low).** The terminal prompt and the runner's credentials pipe were read through a `BufReader`, whose buffer is freed without being wiped. Both now read into buffers that are wiped (67f3db1).
3. **Inherited descriptors were taken on trust (low).** `RUSTYTSC_CREDENTIALS_FD` and `RUSTYTSC_TEST_FD` were turned into `File`s late, whatever they named. A variable left set in a shell could make the session read and close its own Wayland socket. Now both are claimed first thing in `main`, only if they name an open pipe, and the variables are removed (67f3db1).
4. **Debug audio captures (low).** `RUSTYTSC_DEBUG=audio` wrote the session's sound to predictable names in `/tmp`. The files were world-readable and were written through any link left at the name. Now they are new files only, mode 0600 (ba12e7c).
5. **Clipboard capabilities (hardening).** We stepped from one capability set to the next by a length taken from the wire. That was safe only because cliprdr hands us exactly one set it built itself. Now only that set is read (2dd6f09).
6. **`WITH_EMBEDDED_CLI_IN_RDP_FILES` is now explicitly off (hardening).** This is FreeRDP's default. With it on, `/option` lines in a file would be command-line switches (2dd6f09).
7. **The public repository named the AD domain and the test host's address.** Both are gone from the tree. They remain in git history; rewriting history is the owner's call (2dd6f09).

**Checked and fine:**
- **`.rdp` files:** FreeRDP only ever sees `canonical_text()`. FreeRDP's parser knows no key with a local effect beyond those `trust::restrict` turns off. Its ARM transport talks only to the gateway the summary shows, and needs a token we never supply.
- **Graphics:** every surface id, size, rectangle, cache slot and copy point is checked before a codec writes to staging. Staging is GDI's layout or larger. The GPU side checks each upload's length against its rectangle again. Surfaces, cache and queued frames are bounded (`MAX_PIXELS`, `MAX_CACHE_PIXELS`, `MAX_QUEUED_*`).
- **Clipboard:** DIB, PNG and HTML parsing checks every size and offset. Data is capped at 64 MB, and reads and writes have deadlines and thread caps. Remote files go through FreeRDP's FUSE helper, which rejects `..` names. Local files are served only from the list the user copied.
- **Cursors** are capped at 384×384 and 512 shapes. **Audio** formats are capped (8 channels, 384 kHz) and the jitter buffer caps itself.
- **Certificates and prompts:** both fail closed, also on a panic. No callback unwinds into C. Gateway consent defaults to refuse.
- **Signatures:** the signed text is rebuilt from the same entries we apply, and a secure setting outside the scope makes the file invalid.
- **The UDP tunnel** pins its TLS certificate to the main connection's public key (`emt_verify_peer`). Every header field of a datagram is length-checked before use, and a SYN+ACK must echo our random initial sequence number.
- **Repository:** no credentials, keys or captures in the tree or in history.

**Open (not fixed here):**
- ~~**Untrusted `.rdp` files still connect without asking.**~~ Fixed 2026-12-02: the session asks first (below, "Consent prompt").
- **"Verified" publishers.** A file counts as verified when its certificate chains to a trusted authority under OpenSSL's S/MIME-signing purpose. That only changes the name shown: redirections still need `/allow:`.
- **Server redirection** is followed, as mstsc follows it. The new host's certificate is checked, and the credentials prompt now names that host.
- **Shared folders:** FreeRDP's drive channel follows symlinks inside a shared folder out of it, as Windows follows junctions.
- **UDP, upstream FreeRDP.** Out-of-order chunks are buffered whatever the datagram size: up to 32767 slots of up to 64 KB, about 2 GB, for up to 16 s.
  - Who can trigger it: the server, or someone on the path who spoofs the server's address and guesses our port. The injected data then fails TLS, which ends the tunnel anyway.
  - The fix: dropping datagrams larger than the negotiated MTU would cap it at about 40 MB. Reported to FreeRDP as a private security advisory (2026-12-02); waiting on the maintainers.
- **Rust dependency advisories** (`cargo audit`, 2026-12-02, 176 crates): no vulnerabilities. The yanked `pin-project-lite` 0.2.18 (via glib) was updated to 0.2.19. Two warnings remain, both behind `sctk-adwaita` 0.10, which pins `smithay-client-toolkit` 0.19:
  - `memmap2` 0.8.0 (RUSTSEC-2026-0186, unsound): an unchecked range in `advise_range` and `flush_range`. Its only user, `xkbcommon` 0.7, just maps the keymap and calls neither, so it isn't reachable. It goes away with an `smithay-client-toolkit` 0.20+ upgrade, which needs a newer `sctk-adwaita`.
  - `ttf-parser` 0.25.1 (RUSTSEC-2026-0192, unmaintained): parses only the local font the title bar is drawn with, never server data. No maintained replacement yet.

## M1 review (2026-11-29), all findings fixed
1. **Terminal escape injection (medium):** certificate fields, the host and username from an untrusted file and the file summary were printed raw, so a server could repaint the "Connect anyway?" prompt with escape sequences. `prompt::clean` now replaces control characters and bidi overrides.
2. **Thread/fd exhaustion from paste requests (medium):** every server data request started a reader thread with no timeout. Now one read runs at a time with a 5 s deadline (`pipe.rs`, poll-based).
3. Writers to local paste targets had no deadline: now 10 s, at most 8 in flight. 4. A panic in a FreeRDP callback poisoned the desktop lock and crashed the Wayland thread: the lock now tolerates poison. 5. With every shm buffer held by the compositor, the last update could stay unshown: a 4 ms retry timer. 6. The server cursor cache is capped at 512.
- Every function has a doc comment; rustdoc is clean; MSRV raised to 1.87. Live re-test passed (prompts, clipboard both ways, cursors).
- By design: with clipboard redirection on, the server can read local clipboard text whenever text has been copied (as with mstsc).

## M2 review (2026-11-29), since 4599c1a
Reviewed every change since the M1 review (stats hook, Display Control, system-FreeRDP support, overlay, connection bar, decorations, dynamic resolution, GPU scaling). Checked the FFI assumptions against both FreeRDP 3.32.2 and 3.33.1: GDI owns `gfx->custom` and clears it and `SurfaceCommand` on teardown; the disp interface and its `custom` pointer outlive the session loop; every callback is behind `guard`. Buffer copies (bar, overlay, cursor) stay within the shm slot and keep buffer sizes multiples of the buffer scale.
- Fixed: the window title used the `.rdp` file's host uncleaned (bidi or control characters could make the title bar and taskbar show another name); it now uses the cleaned name, as the bar and terminal already did.
- Fixed: if the client-side frame can't be created, the error was reported on every configure; it is now tried once.
- Accepted: FreeRDP's `com.freerdp.crypto` log is cut to fatal messages, which also hides detail of genuine TLS failures (the connection still fails with its own error; `WLOG_LEVEL`/`WLOG_FILTER` restore everything).
- Accepted: a dynamic-resolution request the server refuses isn't retried until the window size changes again.

- **M3 closed (2026-11-30).** The MS-RDPEMSC cursor channel (m3-05) is skipped. The host does offer it, but it carries the same pointer updates the fast path already delivers and we already show. It only helps keep cursor updates apart from graphics when graphics travel over UDP, which we don't use. FreeRDP has no client side for it, so it would need our own DVC plugin. Revisit if UDP transport comes.
  - Still to check on bare metal: zero-copy decoding (issue #2), relative mouse, shortcut capture and HiDPI.
  - Transport is TCP only: the server asks for UDP, and FreeRDP declines because our build leaves out its experimental reliable-UDP client (`WITH_RDPEUDP`). Lossy UDP isn't implemented in FreeRDP. Trying reliable UDP is [issue #4](https://github.com/HLalumiere/rustytsc/issues/4).
- **Other dynamic channels this host offers that we don't handle yet** (drdynvc debug log), for later milestones:
  - `Microsoft::Windows::RDS::Input` (touch and pen; FreeRDP has the rdpei client, not loaded yet);
  - `TextInput_ServerToClientDVC` (IME text input);
  - `Microsoft::Windows::RDS::Location`;
  - `RDCamera_Device_Enumerator` (webcam);
  - `AUDIO_PLAYBACK_LOSSY_DVC` (see issue #1);
  - `Microsoft::Windows::RDS::Notify`;
  - `Microsoft::Windows::RDS::CoreInput`.

## M3 review (2026-11-30), since e40119f
- **Fixed, over-read on GPU-decoded AVC444v2:** NV12 chroma was split into planes exactly half the width wide. AVC444v2's combine (FreeRDP's `ChromaV2ToYUV444`) reads chroma at an offset of a quarter of the aligned width, so it could read a few bytes past each row, and past the buffer on the last one. The split planes now get half the luma stride plus margin. The combine call also skips any rectangle whose v2 reads would leave the decoded planes, whatever the decoder's layout.
- **Fixed, ack lock contention:** acknowledgements took the pipeline lock, which is held while bitmaps decode, so the session thread (which also carries input) could wait on a decode. Acks now have their own lock, which channel close also takes, so none is in flight on a closing channel.
- **Checked, no change:**
  - surface and cache bounds and memory caps (8192 per side, 3×8192² surface pixels, 64M cache pixels);
  - rectangle validation before staging and the GPU, and the GPU's own clipping;
  - duplicate surface ids;
  - cache-entry and surface lifetimes (rdpgfx's tables, freed on evict and close);
  - the queue cap (32 frames);
  - Display Control layouts (sizes clamped, monitor count capped at the server's limit);
  - relative-mouse deltas (clamped to i16);
  - transparent-cursor handling;
  - the hidden-frame click fix.

## Full code review (2026-11-30), all of our code
- **Fixed, .rdp trust bypass (confirmed):** FreeRDP's .rdp parser ends a line at a bare CR as well as LF, while ours split only on LF. A value holding a CR (`zz:s:a<CR>drivestoredirect:s:*<CR>full address:s:evil`) was one harmless entry to `assess`/`restrict` but several lines to FreeRDP. So an untrusted file could redirect every drive, turn off the certificate check and change the target while the prompt showed none of it. Lines with control characters are no longer entries, and `canonical_text` never passes one on.
- **Fixed, unbounded graphics memory:** a frame's ops were held until EndFrame with no limit. A server that never ended a frame, or sent updates that decompress to far more than they cost on the wire, could exhaust memory. The fixes:
  - batches now go out at 64 MB even mid-frame;
  - one command never uploads more than its surface, because overlapping rectangles become their bounding box;
  - the queue to the Wayland thread also stops at 256 MB.
- **Fixed, hang on exit:** if the Wayland connection dropped while the frame queue was full, the channel thread waited for room forever and the session never finished tearing down. The queue is now marked closed before disconnecting.
- **Fixed, live test results:** secrets under three characters (a two-letter domain or user) were not scrubbed; they are now removed as whole words. Bracketed IPv6 hosts are now scrubbed by their bare address too.
- **Fixed, clipboard reply order:** a server request made during a local read was failed ahead of the earlier request's data. Requests now wait and are answered in order.
- **Checked, no change:** AVC444 ChromaV1 row reads stay inside the rectangle in FreeRDP 3.33 (`y < nHeight`, C and SSE). Also checked:
  - pointer, clipboard and prompt handling;
  - certificate text cleaning;
  - the credentials pipe;
  - `/` command lines in .rdp files (off in our FreeRDP build, and stripped anyway).

## Memory pass (2026-12-16)
- **How it was measured:** a session started from Bash (release build, U14's file, about 25 s after connecting), its `/proc/PID/smaps` summed by kind (heap, anonymous, shared, GPU, each library), and an `LD_PRELOAD` allocation tracer (live allocations grouped by call stack, symbolised with `addr2line`, plus glibc's own figures). The tracer and scripts stayed in the session's scratch space; valgrind and heaptrack aren't installed.
- **Before, at 2560×1440 on WSLg:** the session 535 MB (proportional set size), the app 24 MB with no window and about 217 MB with the manager open (most of it the GL driver: LLVM, NVIDIA's libraries, Mesa, and GTK's own start-up). Libraries are about 100 to 160 MB of each process, shared between them.
- **The biggest cost was FreeRDP's planar decoders:** two of them (classic bitmaps and the graphics pipeline), each with scratch for the whole desktop, 18 bytes a pixel: 99 MB at 2560×1440, though servers send planar pictures as tiles (and none at all in 25 s of the GFX session measured). `crates/freerdp/src/planar.rs` keeps each at the largest picture it has had to take, in steps of 64: the pipeline's is freed when our callbacks take over and left out of the codec reset on ResetGraphics; the classic one is freed after `gdi_init` and cut down again after a desktop resize (FreeRDP sizes it to the desktop once the resize callback returns), by a wrapper in front of GDI's bitmap decoder. FreeRDP addresses the scratch by the destination position, so the pipeline now decodes at (0, 0) of a destination that starts at the picture; a unit test decodes FreeRDP-encoded pictures (raw and RLE) into the far corner of a desktop-sized buffer with a picture-sized decoder. Freed memory is handed back with `malloc_trim` on those rare events (about 7 MB more).
- **After:** the GFX session 412 MB (−123 MB), a classic session (`--set=rustytsc graphics pipeline:i:0`) 252 MB from 288, no planar errors in either log. New live case D9 (group 59): classic drawing, before and after a resize.
- **What's left, and why it stays:** hardware video decoding costs about 110 MB per session (libcuda's own state and NVDEC's buffers, 74 MB of it mapped from `/dev/zero`); the **H.264 decoder** setting (`--decoder=software`) trades it for CPU, per connection. GDI's primary surface (14 MB at 2560×1440) is FreeRDP's classic drawing target, unused under the pipeline but needed without it. The rest is the GL and CUDA drivers' own allocations, FreeRDP's compression contexts (zgfx, xcrush: 10 MB) and our surfaces.
- **Live, 2026-12-17:** U14 passed with the review's fixes (#13 send queue, #14 freed viewports; the pointer stayed after closing the tab). D9 failed: drawing without the graphics pipeline is very laggy. A blind A/B (two classic sessions in random order, one with the planar sizing switched off by a temporary switch) found both equally laggy, so the sizing isn't the cause; classic drawing had never been run live before. **Measured (2026-12-17):** the `perf:` line (`--debug=stats`) now times input waiting for FreeRDP's thread and each stage of classic drawing (decode, the desktop lock, the copy, to the redraw, the GPU upload, the swap). The user used a classic session and then a GFX one the same way: input waited 0.04 ms in both and every stage on our side took about 0.5 ms on average (14 ms at worst), but the server sent 0 to 7 updates a second without the pipeline (stretches of none while the user typed and dragged) against 24 to 28 with it. So the lag is in the server's classic update rate, not in our drawing or input.
- **Why the server sends few classic updates (2026-12-17):** network detection. With `connection type:i:7` (auto-detect, the default) the server paces classic updates by what it believes about the link, and here it never measures it: it skips connect-time detection (the message channel stays silent; allowed) and over TCP sends a Network Characteristics Result of 400 ms and 512 kbit/s at once, then only an RTT probe or two and no bandwidth measurement. We received 75 to 126 KB/s, about that budget, in bursts every 2.5 to 3 s while the user dragged. With the UDP tunnel up it reports 454 Mbit/s but an average round trip of 236 ms, then 26 ms (base 1 ms), against a 1.3 to 1.6 ms ping from WSL. A/B with the user: the same classic session with `connection type:i:6`, `networkautodetect:i:0`, `bandwidthautodetect:i:0` got 47 to 78 updates a second against 1 to 7, and stopped freezing. Found on the way: FreeRDP writes its DEBUG and TRACE lines to stdout, so a `WLOG_FILTER` run must keep stdout; and `rdpfile`'s `connection_type`, `network_autodetect` and `bandwidth_autodetect` are parsed but unused (FreeRDP reads the file itself). The user also saw the panel in U14's tab (#17).
- **Fixed (2026-12-17):** `Settings::classic_on_lan` reports a LAN and turns detection off when the graphics pipeline is off and the speed is on auto-detect (FreeRDP sets the same visual effects for both). Live, the user's classic session got 45 to 97 updates a second, "smooth now", and still smooth after a 30-a-second redraw cap was tried and taken out again: drawing is already paced by frame callbacks in a window and by buffer hand-back in a tab. The user found it smoother than with the graphics pipeline (24 to 28 frames a second), which is next to look at. D9 passes by the user's check; not rerun through the runner yet.
- **Graphics pipeline near 30 frames a second (2026-12-17):** A/B with the user, dragging a window: 27 to 32 a second on auto-detect, 35 to 37 with LAN fixed, both feeling locked near 30. Unacknowledged frames sat at 0 or 1, so our acknowledgements don't hold the server back. Likely Windows' own limit for remote sessions (30 by default, `DWMFRAMEINTERVAL` under `HKLM\SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations`, 15 for 60), which classic updates don't follow. Confirmed: with the value set to 15 on the host, the server sends 60 to 100 frames a second; there's no client-side way around it.
- **Hosted video below the server's rate (2026-12-17):** with the host at 60, video arrived at 62 to 74 frames a second but a hosted session passed on 34 to 49. The app draws about 90% of what it gets (upload about 1.5 ms), so the loss is the session's GPU read-back. Two reads in flight (`render::READS`, four buffers in a pool) brought a full picture's read from about 8 ms to 4 or 5 and helped a little. Three reads and six buffers changed nothing: under video load a read takes 13 to 19 ms and they don't overlap on the GPU, so about 33 to 50 frames a second get through and half the server's frames find no free buffer. The read-back's own cost is the limit; passing GPU pictures to the app without the CPU copy (dmabuf) would remove it, where the GPU can share them. Compared with the same video in the session's own full-screen window (no read-back, 1920x1080 against the tab's 2560x1360): the server sent 64 to 72 frames a second and the window showed 37 to 57, paced by frame callbacks. So the own window does better but doesn't reach 60 either, and the sizes differ; then at the same size, a tab maximized on the 1080p monitor (1920x1034): the server sent 64 frames a second and the tab passed on 60 to 62, reads ready in 5 to 9 ms, few waits for a buffer. So at 1080p a tab keeps up with 60, better than the own window (whose frame callbacks under WSLg come less often than every 16 ms); at 2560x1360 the read-back's cost is what holds a tab to 33 to 50.
- **The live test panel (#17, 2026-12-17):** sessions shown in the app had lost the runner's panel (it hangs off the session's own window). The session now sends it as its own overlay layer (`ToApp::TestPanel`, host protocol 4), placed in the view's corner, and keeps the pointer over it from the remote.
