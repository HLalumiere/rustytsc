# Several RemoteApp programs in one session: the plan

Asked for on 2026-12-28. **Built 2026-12-28 and 29** (1.10.0), and
tried on Windows the same day (live case K18). "As built" at the end has what differs from the plan.
Amended the same day with what [#50](https://github.com/HLalumiere/rustytsc/pull/50) taught
(Scarpy19's `--app-control`, see "From #50"). Checked against 1.9.0 the same day: the design
holds; what changed is marked *1.9.0*.

mstsc runs the RemoteApp programs a user starts on one computer over one connection, in one
session. rustytsc makes a connection for each. The goal is mstsc's behaviour: the second
program opens in the session that is there, with no second sign-in, and neither program
disturbs the other.

## Before 1.10.0
- Every start is a `rustytsc-session` process with a connection of its own;
  `disableconnectionsharing` is read and ignored for that reason (`catalog.rs`).
- Where Windows allows one session per user (desktop Windows always, Windows Server by
  default), the second connection takes the session over (seen by #50's author on Windows 10; not
  tried here, step 1 does). The
  first process is cut off with ERRINFO 0x5. FreeRDP doesn't reconnect after that code, so the
  two don't fight over the session, but the user gets a "Connection failed" message, while the
  first program's windows come back under the second process.
- Where Windows allows several sessions, each program gets one: a second sign-in and a
  second Windows session, with its own load on the server.

## The design
**The new process asks the app before it connects.** Starting a program begins as it does now,
with a new `rustytsc-session`. Once it has read its file, checked the signature and asked for
consent, and before it opens Wayland windows or connects, it tells the app what it is about to
start and over which connection. The app knows every running session and answers one of four
things:

| Answer | When | The new process |
|---|---|---|
| Connect | no session matches, and the user agreed if one to the same computer and account is open | goes on as today; the app keeps its key for the next ones |
| Cancelled | the user didn't agree | exits with status 0, as when a file is declined |
| Joined | a session matched, and the server started the program there | exits with status 0 |
| Failed, with the reason | a session matched, and the server refused the program | exits with that message, as when a first program doesn't start (K16) |

Why there, rather than in the app before anything is started: only the session knows the
settings that really apply (the file, less what the user didn't allow, plus the switches), and
an untrusted file must ask its question whether or not a session is there to join.

**The program is started over the host socket.** Every session the app starts has one
(`--host-fd`), RemoteApp ones included, and their event loop reads it already. The prompt
socket won't do: it is read only while a question is open. The session then sends the same
Client Execute message as for its first program.

### What has to match
All settings that shape the connection, compared one by one after consent and switches. A
setting that is missing counts as its default. Left out of the comparison:
- the program's own: `remoteapplicationprogram`, `-name`, `-cmdline`, `-file`, `-guid`, `-icon`,
  `-fileextensions`, the two `-expand...` keys;
- the file's own: `signature`, `signscope`, `rustytsc title`;
- settings rustytsc ignores (`Applies::Ignored`), as nothing depends on them.

A key the catalog doesn't know counts as different. Besides the settings, the account must
match: the user name asked for, and the directory entry's account where the app gives one.
`disableconnectionsharing:i:1`, on either side, means no sharing.

Strict on purpose. A program must never get a redirection its own file wasn't allowed, nor
lose one it needs. Programs from one RD Web feed, or from one directory group, differ only in
what is left out above, so the usual cases match. Anything else gets a connection of its own,
once the user has said so ("Decided by the user", 2).

Values go to the app as hashes beside their key's name: a gateway token never leaves the
session, and the log can still say which setting kept two programs apart.

### Timing
- **The first is still connecting** (two programs started at once, or the password question is
  open): the app holds the second's question until the first is connected, then joins it. If
  the first fails or is cancelled, the second is told to connect.
- **The session is logging off:** it can't be stopped any more, and a connection made now might
  land in it. The app waits until that process has ended (20 s at most), then says Connect;
  if a window holds the logoff up instead, the session starts the program (#50).
- **The connection is broken:** the session starts the program once it is back, or says no if
  it gives up. One the server was asked for just before the break, and hasn't answered, is
  told as failed: the server may or may not have started it, and won't say (#50).
- **The program is started, with no window yet:** the session must not log off meanwhile
  because the last other window closed. A start holds the logoff back until a window shows, or
  for 30 s (10 s here at first; #50 waits 30, and Office can be slow to start). It is over at
  once when the server says that the program didn't start.
- **Which window is whose:** the server doesn't say. As in #50, a new window of its own (no
  owner, never shown before) goes to the oldest program started and still without one.

### From #50
The pull request starts more programs in an open session through a Unix datagram socket,
`--app-control=PATH`: `PROGRAM`, or `PROGRAM NUL ARGUMENTS`. Its author runs Word and Excel
from their own desktop entries with it, live, on Windows 10. It answers the same need from the
other side: the caller finds the session, where here the app does.

**Taken over into this plan:**
- The session's half: a queue of programs asked for, each with its state (waiting, asked,
  started), the logoff held while one is open, and the answers above. #50's `control.rs` and
  its hooks in `rail.rs` are the place to start from in step 2.6, with the host socket in
  place of its own, and its author credited.
- FreeRDP's limits, checked before a start is sent: 260 UTF-16 units of program, 8000 of
  arguments. More is an error there, and the server never answers.
- A start that fails while the first program hasn't shown a window doesn't end the session as
  long as another is open.
- A program asked for during the logoff is started after all if a window holds the logoff up (a
  question whether to save, say). Only if the session does end is the new process told to
  connect.

**Different here:**
- Nobody has to know a path, or whether a session is there. `rustytsc file.rdp --app=...` from
  a desktop entry or a script goes to the app, which finds the session.
- What has to match is compared. With a socket, the caller decides, and a program can get
  another file's redirections.

**Settled with its author (2026-12-28):** asking through the app is enough for them, so
sessions started without the app (`rustytsc-session` in a script) get no way to be asked. Their
Word and Excel differ in nothing that is compared. Two things come of their answer, both in step 2:
a start that waits (2.8), and an icon for each program on GNOME too (2.9).

## Steps
Each stands on its own and merges on the user's go. Step 1 is a patch; step 2 raises the minor
version; steps 3 and 4 follow as they are ready.

### 1. See it happen, and say it well
1. **No live run before the code** (*1.9.0*; there was to be one). #50's author has seen the
   takeover on Windows 10, and the design is the same if a host allows several sessions. The
   live cases at the end ("Tests") cover it.
2. **ERRINFO 0x5 in words.** `bridge::end_reason` and `freerdp::ended_on_purpose` know it:
   "The session was opened from another connection." It is no failure to connect. It stays a
   message, as someone else may have signed in.
3. **The test server learns it:** `rt-server --single-session` sends 0x5 to the connection
   there is when another one is activated, its windows staying. Today two connections to one
   server just share its windows. `run_program` learns a second program (`paint`), with a
   colour of its own.

*Done when* `rail-smoke.sh` has the takeover as a check, with the message.

### 2. The second program joins
1. **`crates/rdpfile`:** the list of keys left out, beside `STEERS`, with a test that puts every
   RemoteApp-page setting on one side or the other, so that a new one can't be forgotten.
2. **`crates/session/src/join.rs`** (new): the key, from the applied file and the switches.
   Switches count as settings do, less `--app`, `--app-args`, the title, the descriptors and
   the file's name. `main.rs` asks right after `module::config`, for RemoteApp only, and only
   with an app there.
3. **`crates/promptproto`** (version 6): `ToLauncher::Join { id, key, program }` and
   `ToSession::Join { id, answer }`.
4. **`crates/hostproto`** (version 13): `ToSession::StartProgram { id, program, arguments }` and
   `ToApp::ProgramStarted { id, result }` (started, refused, failed with the reason).
   `StartProgram` joins the messages `host_message` takes while the session has windows of its
   own; the others are dropped there.
5. **`crates/launcher`:** the choice is a function of its own (the running sessions and a key
   in; join, wait or connect out), so it is tested without GTK. A process that joined counts
   as connected, or `finish` would bring the dialog back.
6. **The session's side:** `RailCommand::Execute` already sends a program. The file to open is
   added to its arguments as FreeRDP does for the first. Answers are matched to starts by
   program, oldest first. A failed start no longer ends a session that has other programs.
7. **`disableconnectionsharing` is honoured:** its catalog entry, tip and wiki text change, and
   it leaves the Unsupported-Options page.
8. **`rustytsc --wait`:** the command stays until its session has ended, with status 0, or
   ends with an error if the program didn't start. WinApps needs it: it takes a program as in
   use for as long as the process it started runs. Today `rustytsc` hands its command line to
   the app that runs already and ends at once, for a first program too. The app can keep the
   handed-over command line open until then, and give it its status. With no app running, the
   command would become the app and stay as long as that does; with `--wait` it starts the app
   as a process of its own and hands over to it. Once step 3.1 tells which windows are a
   program's, the wait is for that program's last window.
9. **An `app_id` for each program,** no longer one for the session, made from the program the
   window is given to ("Which window is whose"); a window with an owner has its owner's. Where
   the desktop takes icons from pixels (KDE) it is used as now. Elsewhere (GNOME) only if a
   desktop entry of that name is installed, as the user's own entry for Word can be: with none,
   the desktop would show a blank icon in place of rustytsc's. The names are documented, for
   such entries. The `app_id` is no setting and doesn't keep two programs apart.

A `rustytsc-session --app=...` typed in a terminal has no app to ask and connects by itself.
The wiki says so.

*Done when* two programs run over one connection in the smoke tests and live, and two that
differ in one redirection don't; each has its own `app_id`, and `rustytsc --wait` ends with the
session, for the first program and for one that joined.

### 3. A session with several programs
1. **After a reconnect to a new session,** all its programs are started again, not only the
   first. A window doesn't say which program it is of, so one the user had closed would come
   back too. Better, if the server answers: ask for each window's application (Get Application
   ID, whose extended answer has the process and its file), and drop a program from the list
   with its last window. Windows answers: #50's author asked for each window with Word, Excel,
   Paint and Explorer in one session (Windows 10), and got the program's path.
2. **The manager** lists the programs under one session in "Active sessions"; Disconnect ends
   them all. An entry that joined has its green dot as long as the session runs, or as long as
   its program does, if the server told.
3. **The windows' `app_id`** (2.9) follows the application the server names, where it does, in
   place of the guess by order: a second document's window is then its own program's too. The
   path is matched to the installed desktop entries, as #50's author does with success on
   GNOME, also for Word's Font dialog and for an Excel window that opened with no title.
   Windows answers for a dialog's own window as well (#50's author, three openings of Font: the
   full path of `WINWORD.EXE`, in 16 and 25 ms where it was timed). So each window is asked for
   by itself, dialogs too; until the answer is there, a window with an owner has its owner's
   `app_id` (2.9), and it keeps that if none comes.

### 4. A longer wait before logging off
A session logs off 2 s after its last window. Closing Word and opening Excel 5 s later
therefore means a new sign-in; Microsoft described a wait of 20 s for this case (read as a
search summary only). Started by the app, a session waits 15 s (20 s at first, see "As built"); from a terminal it stays at
2 s, as nothing can join it. Its smoke tests set the time with a hidden option.

## Before step 2: clicks between programs
With several programs in one session, a click that brings up another program's window can land
on the one that was in front: the activation and the click go to Windows by different ways
([#53](https://github.com/HLalumiere/rustytsc/pull/53), seen with Word, Excel and Explorer). It
happens now and then, and only with windows of more than one program as far as reported, so
sharing makes it everyone's. *1.9.0*: done. #53 is merged (1.8.5), and so are #55 and #56,
which keep dialogs above their window and clicks with a dialog that has to be answered first.

## Tests
| Layer | What it shows |
|---|---|
| Unit | the key: each setting that must split does, each left-out one doesn't, case and default values; the app's choice for each state; both protocols' new messages, cut short and oversized; two starts answered out of order; no logoff while a start is open |
| `rail-smoke.sh` | the session's half with a stand-in app on both sockets: join, refusal while logging off, a program that isn't there beside one that runs, a new session starting both again |
| `launcher-smoke.sh`, given `rt-server --gfx --rail` (it has no RemoteApp now) | the whole way: two entries, one connection in the server's log, two windows; both started at once, one password question; one redirection apart, two connections; the first cancelled, the second connects; `--wait` with the app running, with none, and for a program that doesn't start |
| Live | two new cases beside K16: two programs, one session (copy from one to the other, close one, the other stays, close it, logged off); and `disableconnectionsharing` |

Controls that must fail: the app always answering Connect, and always answering Joined.

## Decided by the user (2026-12-28)
1. **Sharing is on by default,** as in mstsc.
2. **Settings that differ: ask first.** With a RemoteApp session open to the same computer and
   account, a program that can't join it asks before it connects: it may close the other
   program's connection (the server doesn't tell whether it allows one session per user, so
   the question shows on those that allow several too). The question names the programs open and
   the settings that differ. A file with `disableconnectionsharing:i:1` isn't asked about: it
   says itself that it wants a connection of its own.
3. **15 s before logging off,** for sessions of the app; 2 s from a terminal. (20 s until
   K18 on 2026-12-29.)
4. **All four steps** on one branch.

Decided here, and not asked: `prompt for credentials` is a setting like any other. Two programs
that both ask share a session, and the second doesn't ask; the session is open on screen by then.

## As built (2026-12-29)
- **More may differ** between programs that share: the settings of the Diagnostics page, and
  `alternate shell` where it names the same program as `remoteapplicationprogram`.
- **How long the server's answer is waited for:** 120 s, as Windows may be asking its user
  (UAC). A start holds the logoff back for 30 s, as planned.
- **15 s before logging off, not 20:** Windows disconnects a RemoteApp session by itself 20 s
  after its last window
  ([Microsoft](https://learn.microsoft.com/en-us/troubleshoot/windows-server/remote/remoteapp-sessions-disconnected)),
  refuses the logoff from then on, and keeps the session, disconnected. K18 showed it.
- **A program hidden away** (in the notification area, say) isn't ended by another one's
  last window closing: the session is then disconnected with a notice, not logged off.
- **A session that is never shared** logs off after 2 s, as before: nothing can join it.
- **A desktop on the same computer** (reported live, 2026-12-30): a session whose last window
  closed is told to log off now, and the desktop connects after it. Before, Windows asked in
  that session, about 4 s later, whether to let the desktop in: a question about a session
  nobody used. When the 15 s were over first, it signed both out instead. With windows open the desktop connects as ever: Windows' question
  shows among them. Control: `rail-smoke.sh`, `together`.
- **When a program is over:** 5 s after its last window went, where the server names the
  windows' programs. Otherwise, when the session ends.
- **An open session set never to be shared** is asked about too, as a second connection may
  close it. Where only the new program's file says so, nothing is asked.
- **Accounts that may be the same** (`alice` and `corp\alice`, or one that isn't known) don't
  share, and count as the same one for the question.
- **A session whose link to the app is gone** can't be joined; the app asks before a second one.
- **`--wait`** works with every connection, desktops too. In the Flatpak and the AppImage, with
  no app running, the command is the app itself, whose files go with its first process: it then
  stays as long as the app does.
- **The app's half is checked in `rail-smoke.sh`** (`together`), not `launcher-smoke.sh`: the
  server and the windows' helpers are there. Controls: `RAIL_BREAK=join` and `apart`.
- **One live case, K18,** for both that were planned.
- **The names for desktop entries:** a program's windows have the `app_id`
  `io.github.hlalumiere.rustytsc-PROGRAM`: the program file's name in lower case, letters and
  digits only, without `.exe` (`-winword`, `-excel`, `-mspaint`). An entry is found by its own
  file name or its `StartupWMClass`, in the applications folders of `XDG_DATA_HOME` and
  `XDG_DATA_DIRS`.

## Left out
- RD Web feeds, and `enableworkspacereconnect`: no feed is read yet.
- A desktop and a program in one session: Windows doesn't offer it over one connection.
- Sharing between sessions started without the app ("From #50").
