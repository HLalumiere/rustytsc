#!/usr/bin/env bash
# Smoke test for VNC sessions: rustytsc-session against TigerVNC's Xvnc on this machine,
# in a headless sway, driven through a virtual keyboard and pointer and checked from its
# log, pictures of the output (tests/smoke/pix.py) and what an X client on the server's
# desktop saw (xev's log). No remote computer.
#
# The server's desktop is 800x600 at its start: one colour all over (#205080), a red
# rectangle (xmessage, 300x200 at 400,300) and xev's window (200x200 at 20,20), which
# writes down every pointer move, button and key that reaches it. The first server takes
# no size from its clients (-AcceptSetDesktopSize=0), as most VNC servers don't: its
# desktop is scaled to the window, which sway makes as large as the output.
#
# What it checks (docs/PROTOCOLS-PLAN.md, V3):
#   - a VNC connection named by its address (vnc://) signs in and shows the server's
#     desktop in the session's window, pixel for pixel where the server put it;
#   - the pointer and its buttons arrive where the window was clicked;
#   - keys arrive as what they type in our layout: a letter, with Shift, a dead key as
#     the dead key it is, AltGr's level (on a second keyboard with the "us(intl)"
#     layout), and Caps Lock turning the server's lock once, on and off; a server that
#     takes the key itself (QEMU's key event, by scancode: Xvnc with RawKeyboard) gets the
#     key that was pressed, whatever our layout types with it;
#   - the pointer is drawn here in the server's shape, and changes with it, while the
#     server's picture has none;
#   - text copied on either side can be pasted on the other;
#   - sizes: a server that takes none has its desktop scaled to the window, and the
#     session says why; one that does gets the window's size once it says so, and again
#     when the window's size changes or it goes full screen; a size asked for in the file
#     is the window's and the desktop's; without one the desktop keeps its own; in the
#     app's tab (hostprobe, the test host) the desktop follows the tab, and the tab's
#     keys arrive as what they type;
#   - several monitors (two outputs in sway, full screen, "use multimon"): a server that
#     takes a layout gets ours, one screen for each of our monitors, and each monitor
#     shows its part, at once (the picture isn't held for a desktop of one colour); a
#     server whose desktop is its own (tests/smoke/rfb-fixed.py: two screens it lets
#     nobody change) is asked once, says no, and each of its screens shows on one of
#     our monitors, scaled, with the pointer arriving where it was clicked; a monitor
#     unplugged leaves one window, and plugged back two; with "span monitors" the
#     whole picture is cut over the two;
#   - the screens of one machine, each on a port of its own ("vnc heads", as QEMU shows
#     its heads; here two servers): one session, one desktop with the screens side by
#     side, the second signed in with what signed the first in. With a tablet for each
#     screen ("vnc heads tablets") a click and a key reach the server of the screen the
#     pointer is over, in that screen's own place; with one tablet for all, the pointer
#     goes to the first server as a place in the whole desktop. With several monitors,
#     each screen fills one of ours, and a key held while the pointer crosses to the other
#     is released on the server that got it, the other one hearing nothing. Both screens
#     lost and nothing held to sign in again with (/public): the window closed while one
#     asks for its password ends the session at once, and the other asks nothing;
#   - a slow connection (a relay of 4 Mbit/s): the picture's quality goes down; the window
#     made larger and put back before the server's word on that has come: the server's
#     desktop ends at the window's size, not at the one in between;
#   - settings: a session that only looks ("vnc view only") says so in its title and
#     sends no click, key, size or clipboard of ours, while the server's picture and
#     clipboard still come; a quality, the server's own pointer in the picture (there
#     with ours away) and a clipboard kept apart are taken from the file; without the GPU (--renderer=shm)
#     the picture, the pointer and a new size are as with it; --check names a VNC file's
#     server and its own settings, and of the rest only what VNC has; a file from
#     elsewhere asks before it connects, for the clipboard alone; --forget removes the
#     server's password;
#   - the mouse's "back" and "forward" buttons arrive as the server's buttons 8 and 9
#     where it is TigerVNC 1.15 or later; an older one takes seven buttons, and they
#     go nowhere and harm nothing;
#   - closing the window ends the session with exit 0; a server that goes away ends it
#     with a sentence; a port nobody listens on fails with one, and exit 1;
#   - a server that stands still (Xvnc stopped, not ended) is given up after nine
#     seconds of nothing, with "Reconnecting to …" over the picture; once it goes on the
#     session is back at the first attempt, the picture the server's and the mouse
#     ours again. It keeps no password: the one that signed it in is held in the keyring
#     for its length (in memory there, never on disk), signs it in again, and is gone
#     from there once the session has ended; a saved one is read again; with /public,
#     which keeps off the keyring, the password is asked for again;
#   - in a sandbox where libsecret keeps what it is given in a file (a Flatpak on GNOME or
#     KDE; here SNAP_NAME and a stand-in Secret portal, tests/smoke/fake-secret-portal.py),
#     that password is in the keyring's memory all the same, never in the file, and what
#     versions to 1.8.2 left in the file and its copy is removed;
#   - a session that isn't encrypted says so: in the log, in the password's question and
#     in the window's title;
#   - the sign-in: a wrong password from the runner's pipe is the server's "no" (exit 1);
#     typed on a terminal (tests/smoke/pty-run.py), a wrong one is asked for again on a
#     new connection, and the right one is remembered in the keyring where the user says
#     so. The next session sends it over a connection that isn't encrypted only once the
#     user accepts that, and with "always" the ones after it sign in with nobody asked;
#   - a certificate that doesn't verify (VeNCrypt's X509Vnc) and a key nothing vouches
#     for (RA2): refused with nobody to ask; shown and asked about on a terminal;
#     remembered where the user says so, and then not asked about; refused when it isn't
#     one --cert-fingerprint names; asked about with a warning when it changed; and a
#     server known by one that shows neither isn't connected to without a yes;
#   - TLS without a certificate (TLSVnc, which TigerVNC offers by itself) is taken before
#     VNC authentication as it is: the session is encrypted, and the log and the
#     password's question say that the server isn't checked.
#
# Usage: scripts/vnc-smoke.sh [--keep]
#   It runs itself inside tests/smoke/headless-env.sh. Build first:
#   scripts/cargo.sh build -p rustytsc-session -p hostproto -p rfb --bins --examples. Logs and pictures in /tmp/rt-vnc
#   (SMOKE_DIR). Needs tigervnc-standalone-server (Xtigervnc, vncpasswd), xsetroot,
#   xmessage, xev, xdpyinfo, xrandr, grim, openssl, and wl-clipboard and Python with GTK 4 for the clipboard checks,
#   ffplay for the slow connection's (skipped without them). Without Xtigervnc the whole script is skipped. Where
#   SMOKE_REQUIRE_XVNC, SMOKE_REQUIRE_GI or SMOKE_REQUIRE_FFMPEG is set (CI's runner has them: scripts/smoke.sh
#   --ci), what would be skipped for want of them fails instead.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-vnc}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
source "$ROOT/tests/smoke/input.sh"
VNC_DISPLAY=${VNC_DISPLAY:-78}
VNC_PORT=$(( 5900 + VNC_DISPLAY ))
SLOW_PORT=$(( VNC_PORT + 200 ))
# A second server, for a machine's second screen.
HEAD_DISPLAY=$(( VNC_DISPLAY + 3 ))
HEAD_PORT=$(( VNC_PORT + 3 ))
PASSWORD=smoke123
DW=800
DH=600

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
skip() { echo "SKIP: $*"; }
# check WHAT COMMAND...: pass or fail on the command's status, with its output.
check() {
    local what=$1 out
    shift
    if out=$("$@" 2>&1); then pass "$what${out:+ ($out)}"; else fail "$what${out:+ ($out)}"; fi
}

if ! command -v Xtigervnc > /dev/null; then
    [ -z "${SMOKE_REQUIRE_XVNC:-}" ] || { fail "no Xtigervnc on this machine, where SMOKE_REQUIRE_XVNC requires it"; exit 1; }
    skip "no Xtigervnc on this machine (tigervnc-standalone-server): nothing checked"
    exit 0
fi
[ -x "$BIN/rustytsc-session" ] || { echo "$BIN/rustytsc-session is missing: scripts/cargo.sh build -p rustytsc-session"; exit 2; }
for tool in grim swaymsg python3 vncpasswd xsetroot xmessage xev xdpyinfo xrandr stdbuf openssl; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

# on_x COMMAND...: an X client on the server's desktop (and nowhere near sway).
on_x() { env -u WAYLAND_DISPLAY DISPLAY=":$VNC_DISPLAY" "$@"; }
# on_x_bg COMMAND... &: the same in the background: the program in this shell's place, so
# that $! is the program's (on_x's would be a shell's, and ending that one leaves the
# program running). Only ever with "&".
on_x_bg() { exec env -u WAYLAND_DISPLAY DISPLAY=":$VNC_DISPLAY" "$@"; }

# Gone once it returns: the next server takes the same display and port.
stop_server() {
    [ -n "${XEV_PID:-}" ] && kill "$XEV_PID" 2> /dev/null
    [ -n "${XMSG_PID:-}" ] && kill "$XMSG_PID" 2> /dev/null
    smoke_end "${XVNC_PID:-}"
    XEV_PID= XMSG_PID= XVNC_PID=
}
# server_up PID LOG DISPLAY COLOUR: the server PID, writing LOG, listens and has its
# desktop painted, within 10 s. By its own word first: another server on the display (one
# a killed run left) would answer xsetroot as well. Each try has its end: a server that
# stands still answers never, and the watchdog can't break a command the script waits on.
server_up() {
    local i
    for i in $(seq 100); do
        kill -0 "$1" 2> /dev/null || return 1
        grep -aq "Listening for VNC connections" "$2" \
            && timeout 2 env -u WAYLAND_DISPLAY DISPLAY=":$3" xsetroot -solid "$4" 2> /dev/null && return 0
        sleep 0.1
    done
    return 1
}
# The server with a desktop of its own (tests/smoke/rfb-fixed.py), if it runs.
stop_fixed() { [ -n "${FIXED_PID:-}" ] && kill "$FIXED_PID" 2> /dev/null; FIXED_PID=; }
# The second screen's server, if it runs.
stop_head() {
    [ -n "${HEAD_XEV_PID:-}" ] && kill "$HEAD_XEV_PID" 2> /dev/null
    smoke_end "${HEAD_PID:-}"
    HEAD_XEV_PID= HEAD_PID=
}
# Only this run's sessions (see smoke_kill), the server and sway. Once.
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    kb_stop
    drop_pointer
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "^$BIN/rustytsc-session "
    kill ${FILM_PID:-} ${RELAY_PID:-} ${SECRET_PID:-} 2> /dev/null
    kill -CONT ${FILM_PID:-} 2> /dev/null # (if it was held)
    stop_server
    stop_fixed
    stop_head
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the sessions, the server and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
smoke_build_helpers || exit 2
smoke_start_sway < /dev/null || { stop; exit 2; }
smoke_watchdog 600
# A keyboard and a pointer that stay: the focused session has the keyboard, so it hears
# of the selection (wl_data_device's selection goes to the focused client only); a click
# gives it the input serial its own selection needs.
kb_start || { echo "vk didn't start"; stop; exit 2; }
keep_pointer
PIX="python3 $ROOT/tests/smoke/pix.py"
BLUE="32 80 128"
RED="160 48 32"

# start_server ARGS...: Xvnc with the desktop described above. Sets XVNC_PID.
start_server() {
    printf '%s\n' "$PASSWORD" | vncpasswd -f > "$W/passwd" 2> /dev/null
    chmod 600 "$W/passwd"
    env -u WAYLAND_DISPLAY Xtigervnc ":$VNC_DISPLAY" -rfbport "$VNC_PORT" -localhost=1 -geometry "${DW}x${DH}" -depth 24 \
        -desktop "smoke desktop" -noreset -Log "*:stderr:100" "$@" > "$W/xvnc.log" 2>&1 &
    XVNC_PID=$!
    server_up "$XVNC_PID" "$W/xvnc.log" "$VNC_DISPLAY" '#205080' || { echo "Xvnc didn't start:"; tail -5 "$W/xvnc.log"; return 2; }
    on_x_bg xmessage -geometry 300x200+400+300 -bg '#a03020' -fg '#a03020' -buttons "" " " > /dev/null 2>&1 &
    XMSG_PID=$!
    on_x_bg stdbuf -oL xev -geometry 200x200+20+20 > "$W/xev.log" 2>&1 &
    XEV_PID=$!
    sleep 0.5
}

# The session's windows, one a line: "NAME|FULLSCREEN|X Y W H|PID".
cat > "$W/wins.py" <<'PY'
import json, sys
def walk(n):
    if n.get("app_id") == sys.argv[1]:
        r, w = n["rect"], n["window_rect"]
        print("%s|%s|%d %d %d %d|%s" % (n.get("name"), n.get("fullscreen_mode", 0), r["x"] + w["x"], r["y"] + w["y"], w["width"], w["height"], n.get("pid")))
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))
PY
wins() { swaymsg -t get_tree | python3 "$W/wins.py" "$APP_ID"; }
wait_win() {
    local i
    for i in $(seq $(( $2 * 5 ))); do
        [ "$(wins | wc -l)" = 1 ] && wins | grep -qE "$1" && return 0
        sleep 0.2
    done
    return 1
}
picture() { grim -t ppm -o HEADLESS-1 "$W/$1.ppm"; }
mark() { wc -l < "$1"; }
since() { tail -n +"$(( $2 + 1 ))" "$1"; }
# smoke_wait FILE ERE SECS: until a line of the file matches.
smoke_wait() {
    local i
    for i in $(seq $(( $3 * 5 ))); do grep -aqE "$2" "$1" 2> /dev/null && return 0; sleep 0.2; done
    return 1
}

# start_session NAME FILE ARGS...: a session on the server, signed in, its window there.
# Sets SPID and LOG. No terminal, so a question nobody expected fails it at once. The
# runner's pipe gives the password, unless NO_PIPE is set.
start_session() {
    local name=$1 file=$2
    shift 2
    LOG=$W/$name.log
    if [ -n "${NO_PIPE:-}" ]; then
        setsid timeout 120 "$BIN/rustytsc-session" "$file" --trust-file --debug=vnc "$@" < /dev/null > "$LOG" 2>&1 &
    else
        setsid timeout 120 "$BIN/rustytsc-session" "$file" --trust-file --credentials-fd=9 --debug=vnc "$@" \
            9< <(printf 'vnc\n%s\n' "$PASSWORD") < /dev/null > "$LOG" 2>&1 &
    fi
    SPID=$!
    signed_in "$name"
}
# signed_in NAME: the session writing $LOG signs in and has its window.
signed_in() {
    if ! smoke_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 30 || ! grep -aq "signed in to the remote computer" "$LOG"; then
        fail "$1: no sign-in"
        tail -5 "$LOG"
        return 1
    fi
    wait_win . 10 || { fail "$1: no window"; return 1; }
}
# on_terminal NAME SECS [--answer PROMPT REPLY]... -- ARGS...: a session on a terminal of
# its own (the file FILE, else win.rustytsc), its questions answered in order
# (pty-run.py). In the background: sets SPID
# and LOG. The runner's pipe is passed on when descriptor 9 is open.
on_terminal() {
    local name=$1 secs=$2 answers=()
    shift 2
    while [ "$1" != -- ]; do answers+=("$1"); shift; done
    shift
    LOG=$W/$name.log
    python3 "$ROOT/tests/smoke/pty-run.py" "$LOG" "$secs" "${answers[@]}" -- "$BIN/rustytsc-session" "${FILE:-$W/win.rustytsc}" --trust-file --debug=vnc "$@" &
    SPID=$!
}
# accept_unprotected NAME: a session on a terminal is asked before it sends the saved
# password to a server that isn't encrypted, and told "always".
accept_unprotected() {
    on_terminal "$1" 60 --answer "Connect anyway?" "a" --
    signed_in "$1" || return 0
    has "tty: If you go on, your password is sent without asking for it." && pass "$1: asked before the saved password goes unencrypted" || fail "$1: the question doesn't say that the password is sent"
    grep -qx "vnc	$PLACE	unprotected	plain" "$XDG_CONFIG_HOME/rustytsc/servers" 2> /dev/null && pass "$1: and \"always\" is kept" || fail "$1: \"always\" isn't kept"
    end_session 0
}
# refused NAME WHAT ARGS...: a session with nobody to ask (no terminal) doesn't connect:
# exit 1, and WHAT (grep -E) in its log.
refused() {
    local name=$1 what=$2 rc
    shift 2
    LOG=$W/$name.log
    setsid timeout 60 "$BIN/rustytsc-session" "$W/win.rustytsc" --trust-file --credentials-fd=9 --debug=vnc "$@" \
        9< <(printf 'vnc\n%s\n' "$PASSWORD") < /dev/null > "$LOG" 2>&1
    rc=$?
    if [ "$rc" = 1 ] && grep -aqE -- "$what" "$LOG"; then pass "$name: not connected (exit 1), and why"; else fail "$name: exit $rc, or no reason given"; tail -4 "$LOG"; fi
    grep -aq "signed in to the remote computer" "$LOG" && fail "$name: it signed in"
    return 0
}
end_session() {
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
    gone "${1:-0}" "closing the window"
}
# gone STATUS HOW: the session ends within 10 s, with that status.
gone() {
    local i rc
    for i in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
    if kill -0 "$SPID" 2> /dev/null; then
        fail "$(basename "$LOG" .log): still running 10 s after $2"
        kill "$SPID" 2> /dev/null
        return 1
    fi
    wait "$SPID"; rc=$?
    [ "$rc" = "$1" ] && pass "$(basename "$LOG" .log): ended after $2 (exit $rc)" || fail "$(basename "$LOG" .log): exit $rc after $2, not $1"
}
has() { grep -aqF -- "$1" "$LOG"; }
# xkeys MARK [LOG]: the keys xev saw since MARK (in that log), in a line: "+a -a +Shift_L +B -B -Shift_L ".
# Those the server sent: an event with key code 0 is xev's own input method saying what
# a dead key and a letter made (see composed).
xkeys() {
    since "${2:-${XEV_LOG:-$W/xev.log}}" "$1" | awk '/^Key(Press|Release) event/ { ev = ($1 == "KeyPress") ? "+" : "-" }
        /keycode 0 \(keysym 0x/ { next }
        /\(keysym 0x/ { s = $0; sub(/^.*\(keysym 0x[0-9a-f]+, /, "", s); sub(/\).*$/, "", s); printf "%s%s ", ev, s }'
}
# typed WHAT WANT STEPS...: the keyboard's steps arrive at xev as WANT (see xkeys), within
# 5 s. With VK_SYMBOLS set, on a keyboard of its own with that layout. With XEV_LOG set,
# at the xev that writes there (the second screen's).
typed() {
    local what=$1 want=$2 m i got=
    shift 2
    m=$(mark "${XEV_LOG:-$W/xev.log}")
    TYPED_MARK=$m
    if [ -n "${VK_SYMBOLS:-}" ]; then timeout 20 "$W/vk" m0 s300 "$@" s200; else kb "$@"; fi
    for i in $(seq 25); do got=$(xkeys "$m"); [ "$got" = "$want" ] && break; sleep 0.2; done
    [ "$got" = "$want" ] && pass "$what ($got)" || fail "$what: xev saw '$got', not '$want'"
}
# desk: the server's desktop as it is now, "WIDTHxHEIGHT".
desk() { on_x xdpyinfo 2> /dev/null | awk '/dimensions:/ { print $2 }'; }
# desk_is WIDTHxHEIGHT SECS WHAT: it becomes that within SECS seconds.
desk_is() {
    local i got=
    for i in $(seq $(( $2 * 5 ))); do got=$(desk); [ "$got" = "$1" ] && break; sleep 0.2; done
    [ "$got" = "$1" ] && pass "$3 ($got)" || fail "$3: the server's desktop is $got, not $1"
}
# The window's content on the output: sets WX WY WW WH.
window_box() { IFS='| ' read -r _ _ WX WY WW WH _ <<< "$(wins | sed 's/^[^|]*|//; s/^/x|/')"; }
# at LX LY: the output's pixel for the desktop's pixel (LX, LY), in the window as it is.
at() { echo "$(( WX + $1 * WW / DW )) $(( WY + $2 * WH / DH ))"; }
# box X0 Y0 X1 Y1: the output's box for that box of the desktop.
box() { echo "$(at "$1" "$2") $(at "$3" "$4")"; }

"$BIN/rustytsc-session" --capabilities < /dev/null > "$W/capabilities.txt" 2>&1
echo "renderer: $(grep -a 'capability gpu' "$W/capabilities.txt")"

start_server -AcceptSetDesktopSize=0 -SecurityTypes VncAuth -PasswordFile "$W/passwd" || { stop; exit 2; }

# --- A desktop in a window: the picture, the pointer, keys, the end ---------------------
printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\n' "$VNC_PORT" > "$W/win.rustytsc"
if start_session win "$W/win.rustytsc"; then
    pass "a connection named by vnc:// signs in with the password"
    has "vnc: reached 127.0.0.1:$VNC_PORT" && pass "the trace names the address reached" || fail "no 'reached' line in the trace"
    has "; the picture to the bit while it arrives in time, as JPEG on a slow connection; the pointer" && pass "with no quality in the file, the picture's follows the connection" || fail "the trace doesn't say that the picture's quality follows the connection"
    has "vnc: updates come as the server has them (ContinuousUpdates)" && pass "Xvnc's updates come as it has them, with no request for each" || fail "no word in the trace on updates that come unasked"
    has "a desktop of ${DW}x${DH}, named \"smoke desktop\"" && pass "the server's desktop is ${DW}x${DH}, by its name" || fail "the desktop's size or name isn't in the trace"
    has "vnc: this session is not encrypted" && pass "the log says the session isn't encrypted" || fail "no word in the log on the session not being encrypted"
    wins | grep -q "^Not encrypted - 127.0.0.1 - Remote Desktop Connection|" && pass "and so does the window's title" || fail "the title doesn't say it: $(wins)"
    sleep 1.5
    window_box
    echo "window: $(wins)"
    # The window is the output's size and the server takes none: asked once, refused,
    # and the desktop is scaled to the window from then on.
    has "vnc: the server didn't take the size we asked for: its settings don't allow it" && pass "a server that takes no size says so, once asked" || fail "no word on the size the server refused"
    [ "$(grep -ac "the server didn't take the size" "$LOG")" = 1 ] && [ "$(desk)" = "${DW}x${DH}" ] && pass "it isn't asked again, and its desktop stays ${DW}x${DH}" || fail "asked $(grep -ac "the server didn't take the size" "$LOG") times; the desktop is $(desk)"
    picture win
    check "the desktop's colour fills the window" $PIX "$W/win.ppm" near $(box 0 0 $DW $DH) $BLUE 6 0.70
    check "the red rectangle is where the server has it" $PIX "$W/win.ppm" near $(box 410 310 690 490) $RED 6 0.95
    check "and nowhere else" $PIX "$W/win.ppm" near $(box 410 40 690 280) $BLUE 6 0.99
    # The pointer: a click inside xev's window, at the desktop's (120, 150).
    XM=$(mark "$W/xev.log")
    tap $(at 120 150)
    sleep 1
    since "$W/xev.log" "$XM" > "$W/click.txt"
    grep -A3 "^ButtonPress" "$W/click.txt" | grep -q "root:(120,150)" && pass "a click arrives where the window was clicked" || { fail "no ButtonPress at 120,150 on the server"; grep -A3 "^Button" "$W/click.txt" | head -8; }
    grep -A4 "^ButtonRelease" "$W/click.txt" | grep -q "button 1" && pass "and is released: the left button" || fail "no release of button 1"
    # The mouse's side buttons. "Back" is PointerEvent's eighth button, "forward" a
    # ninth, which has a place only in a second mask of buttons. TigerVNC has both from
    # 1.15 on; an older Xvnc takes seven buttons (a raw PointerEvent with the eighth's
    # bit gives no event there either): nothing arrives, and what follows does as ever.
    # (Ubuntu 26.04's says nothing to -version: then the version its program holds.)
    TV_SAYS=$(Xtigervnc -version 2>&1)
    [[ $TV_SAYS == *TigerVNC\ [0-9]* ]] || TV_SAYS=$(grep -aoE 'TigerVNC [0-9]+\.[0-9]+' "$(command -v Xtigervnc)")
    read -r TV_MAJOR TV_MINOR <<< "$(sed -n 's/.*TigerVNC \([0-9]*\)\.\([0-9]*\).*/\1 \2/p' <<< "$TV_SAYS" | head -1)"
    for side in "275 8 back" "276 9 forward"; do
        read -r code number name <<< "$side"
        XM=$(mark "$W/xev.log")
        timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(at 120 150) "$code" 1
        sleep 1
        since "$W/xev.log" "$XM" > "$W/side.txt"
        if [ "${TV_MAJOR:-0}" -gt 1 ] || { [ "${TV_MAJOR:-0}" = 1 ] && [ "${TV_MINOR:-0}" -ge 15 ]; }; then
            grep -A4 "^ButtonPress" "$W/side.txt" | grep -q "button $number" && pass "the mouse's \"$name\" button arrives as button $number" \
                || { fail "no ButtonPress of button $number for \"$name\""; grep -A4 "^Button" "$W/side.txt" | head -6; }
        else
            grep -q "^ButtonPress" "$W/side.txt" && { fail "\"$name\" arrived as a button on TigerVNC ${TV_MAJOR:-?}.${TV_MINOR:-?}, which takes seven"; grep -A4 "^ButtonPress" "$W/side.txt" | head -6; } \
                || pass "\"$name\" goes nowhere on TigerVNC ${TV_MAJOR:-?}.${TV_MINOR:-?}, which takes seven buttons"
        fi
    done
    XM=$(mark "$W/xev.log")
    tap $(at 120 150)
    sleep 1
    since "$W/xev.log" "$XM" | grep -A4 "^ButtonPress" | grep -q "button 1" && pass "and the left button after them, as ever" || fail "no ButtonPress of button 1 after the side buttons"
    # Keys. The pointer is over xev's window, which has them: X has no window manager
    # here to give the keyboard to another.
    typed "a key arrives as the letter it types" "+a -a " +30 -30
    typed "with Shift, as the capital" "+Shift_L +B -B -Shift_L " +42 m1 +48 -48 m0 -42
    typed "Ctrl and a letter: the modifier and the letter" "+Control_L +c -c -Control_L " +29 m4 +46 -46 m0 -29
    # Another layout, on a keyboard of its own: US international. The dead key goes as
    # it is (the server's programs make "é" of it and the "e"), and AltGr is the level 3
    # shift, with which the 5 is the euro sign.
    VK_SYMBOLS='pc+us(intl)+inet(evdev)' typed "a dead key goes as the dead key, the letter after it as itself" "+dead_acute -dead_acute +e -e " +40 -40 +18 -18
    # xev's input method then says what the two made: the "é", in an event of its own.
    since "$W/xev.log" "$TYPED_MARK" | grep -q "keycode 0 (keysym 0xe9, eacute)" && pass "and the program there makes its letter of the two (eacute)" || fail "xev composed no eacute from the dead key and the e"
    VK_SYMBOLS='pc+us(intl)+inet(evdev)' typed "AltGr and a key: what the two type here" "+ISO_Level3_Shift +EuroSign -EuroSign -ISO_Level3_Shift " +100 m128 s100 +6 -6 m0 -100
    # A French keyboard has its "a" where this server's layout has the "q" (key 16). The
    # key goes with what it types and with its scancode (QEMU's key event, which Xvnc
    # takes); this server goes by what it types.
    VK_SYMBOLS='pc+fr+inet(evdev)' typed "a key of another layout arrives as what it types here" "+a -a " +16 -16
    # Caps Lock: its key and then our lock's state reach the server; its lock turns once.
    caps() { on_x xset q | grep -o "Caps Lock: *o[nf]*" | awk '{ print $NF }'; }
    [ "$(caps)" = off ] || fail "the server's Caps Lock is on before the test"
    kb +58 -58 l2 s500
    [ "$(caps)" = on ] && pass "Caps Lock pressed here turns the server's on (once)" || fail "after Caps Lock the server's is $(caps)"
    typed "and a letter is its capital" "+A -A " +30 -30
    kb +58 -58 l0 s500
    [ "$(caps)" = off ] && pass "pressed again, it is off there" || fail "after the second Caps Lock the server's is $(caps)"
    typed "and a letter is small again" "+a -a " +30 -30
    end_session 0
    has "Connection failed" && fail "the log speaks of a failure: $(grep -a 'Connection failed' "$LOG")" || pass "no failure in the log"
fi

# --- The clipboard, as text, both ways ---------------------------------------------------
if command -v wl-copy > /dev/null && command -v wl-paste > /dev/null && python3 -I -c 'import gi; gi.require_version("Gtk", "4.0"); from gi.repository import Gtk' 2> /dev/null; then
    cat > "$W/clip.py" <<'PY'
# The X clipboard, through GTK 4: "set TEXT SECONDS" holds it, "get" prints its text.
import sys
import gi
gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, GLib, Gtk
Gtk.init()
clip = Gdk.Display.get_default().get_clipboard()
loop = GLib.MainLoop()
if sys.argv[1] == "set":
    clip.set_content(Gdk.ContentProvider.new_for_bytes("text/plain;charset=utf-8", GLib.Bytes.new(sys.argv[2].encode())))
    GLib.timeout_add(int(float(sys.argv[3]) * 1000), loop.quit)
else:
    def done(c, result):
        try:
            print("got:", repr(c.read_text_finish(result)))
        except Exception as e:
            print("error:", e)
        loop.quit()
    GLib.timeout_add(300, lambda: clip.read_text_async(None, done) and False)
    GLib.timeout_add(5000, loop.quit)
loop.run()
PY
    xclip() { on_x env GDK_BACKEND=x11 python3 -I "$W/clip.py" "$@" 2> /dev/null; }
    if start_session clip "$W/win.rustytsc" --debug=clip; then
        window_box
        # A click on the desktop's plain part: the session has the keyboard and a serial.
        tap $(at 500 100)
        sleep 0.5
        # Theirs to ours: an X client copies, we paste.
        xclip set "from the server 1" 6 &
        CLIP_PID=$!
        for _ in $(seq 25); do wl-paste -l 2> /dev/null | grep -q "^application/x-rustytsc-remote-" && break; sleep 0.2; done
        got=$(timeout 5 wl-paste -n 2> /dev/null)
        [ "$got" = "from the server 1" ] && pass "text copied on the server pastes here" || fail "pasted here: '$got', not the server's text"
        wait "$CLIP_PID" 2> /dev/null
        # Ours to theirs.
        printf 'from here 2' | wl-copy
        smoke_wait "$LOG" "our clipboard is asked for|offering \[[^]]" 5
        got=$(xclip get)
        [ "$got" = "got: 'from here 2'" ] && pass "text copied here pastes on the server" || fail "pasted on the server: \"$got\", not our text"
        end_session 0
    fi
elif [ -n "${SMOKE_REQUIRE_GI:-}" ]; then
    fail "the clipboard: wl-clipboard or Python's GTK 4 is missing, where SMOKE_REQUIRE_GI requires them"
else
    skip "the clipboard: wl-clipboard or Python's GTK 4 is missing"
fi

# --- The password: wrong, typed, remembered ----------------------------------------------
PLACE=127.0.0.1:$VNC_PORT
LOG=$W/wrong.log
setsid timeout 60 "$BIN/rustytsc-session" "$W/win.rustytsc" --trust-file --credentials-fd=9 --debug=vnc 9< <(printf 'vnc\nwrong123\n') < /dev/null > "$LOG" 2>&1
rc=$?
[ "$rc" = 1 ] && has "Connection failed: the server didn't accept the sign-in" && pass "a wrong password from the runner's pipe: the server's no, exit 1" || { fail "a wrong password from the pipe: exit $rc"; tail -3 "$LOG"; }
has "asking again" && fail "and it asked again, with nobody to ask" || pass "and it isn't tried again"
# On a terminal: a wrong one first (and no, don't remember that), then the right one.
on_terminal typed 90 --answer "Password:" "wrong123" --answer "Remember this password" "n" --answer "Password:" "$PASSWORD" --answer "Remember this password" "y" --
if signed_in typed; then
    pass "a wrong password typed, then the right one: signed in"
    has "tty: Signing in to the remote computer $PLACE" && pass "the question names the server and its port" || fail "the question doesn't name $PLACE"
    has "tty: This connection is not encrypted" && pass "and says the connection isn't encrypted" || fail "the question doesn't say the connection isn't encrypted"
    has "asking again" && has "tty: The password was not accepted. Try again." && pass "the second question says the first password wasn't accepted" || fail "no word of the refusal at the second question"
    [ "$(grep -ac "vnc: reached" "$LOG")" = 2 ] && pass "each try was a connection of its own" || fail "$(grep -ac "vnc: reached" "$LOG") connections, not 2"
    grep -a "Username" "$LOG" | grep -q . && fail "a user name was asked for" || pass "no user name was asked for"
    smoke_wait "$LOG" "keyring: saved the password for the VNC server $PLACE" 10 && pass "the password is saved for the server and its port" || { fail "the password wasn't saved"; grep -a "keyring" "$LOG"; }
    grep -q "	unprotected	" "$XDG_CONFIG_HOME/rustytsc/servers" 2> /dev/null && fail "remembering it accepted the unencrypted connection for good" || pass "and that accepts nothing for the next session"
    end_session 0
    grep -aqF -e "wrong123" -e "$PASSWORD" "$LOG" && grep -av "typed \"" "$LOG" | grep -aqF -e "wrong123" -e "$PASSWORD" && fail "a password is in the log beyond what was typed" || pass "no password in the log beyond the typing"
fi
# The next session: with nobody to ask, the saved password isn't sent unencrypted. Once
# that is accepted, nobody is asked.
LOG=$W/saved-nobody.log
setsid timeout 60 "$BIN/rustytsc-session" "$W/win.rustytsc" --trust-file --debug=vnc < /dev/null > "$LOG" 2>&1
rc=$?
[ "$rc" = 1 ] && has "Connection failed: the connection to $PLACE isn't protected, and wasn't accepted" && ! has "with the saved password" && pass "with nobody to ask, the saved password isn't sent unencrypted (exit 1)" || { fail "saved-nobody: exit $rc, or the password was sent"; tail -4 "$LOG"; }
accept_unprotected saved-asked
if NO_PIPE=1 start_session saved "$W/win.rustytsc"; then
    has "keyring: signing in to the VNC server $PLACE with the saved password" && pass "the next session signs in with the saved password" || fail "signed in, but not by the keyring's word"
    end_session 0
fi
# /public keeps off the keyring: with nobody to ask, the sign-in is given up.
LOG=$W/public.log
setsid timeout 60 "$BIN/rustytsc-session" "$W/win.rustytsc" --trust-file --debug=vnc /public < /dev/null > "$LOG" 2>&1
rc=$?
has "keyring: not used (/public)" && ! has "signed in to the remote computer" && pass "with /public the saved password isn't used (exit $rc)" || { fail "/public: the keyring was used, or nothing said"; tail -3 "$LOG"; }

# --- A server that goes away ---------------------------------------------------------------
if start_session gone "$W/win.rustytsc"; then
    stop_server
    gone 0 "the server going away"
    # (Every end is logged as "ended: REASON": the reason has to be the server's.)
    ENDED=$(grep -aoE "vnc: ended: .*" "$LOG" | tail -1)
    [[ $ENDED == "vnc: ended: Server {"* || $ENDED == 'vnc: ended: Error("the server closed the connection'* ]] \
        && pass "the end is the server's, in the log ($ENDED)" || fail "the log doesn't say that the server ended it: ${ENDED:-no 'ended:' line}"
fi

# --- Nobody listening ----------------------------------------------------------------------
LOG=$W/nobody.log
timeout 60 "$BIN/rustytsc-session" "$W/win.rustytsc" --trust-file < /dev/null > "$LOG" 2>&1
rc=$?
[ "$rc" = 1 ] && pass "a port nobody listens on: exit 1" || fail "a port nobody listens on: exit $rc, not 1"
has "Connection failed: no connection to 127.0.0.1, port $VNC_PORT: nothing listens there" && pass "and says so in a sentence" || { fail "no sentence for it"; tail -3 "$LOG"; }

# --- Through an SSH tunnel (tests/smoke/fake-ssh.py stands in for ssh) ---------------------
mkdir -p "$W/bin" && ln -sf "$ROOT/tests/smoke/fake-ssh.py" "$W/bin/ssh"
export FAKE_SSH_LOG=$W/ssh.log
sed "s|^full address.*|full address:s:vnc://localhost:$VNC_PORT|" "$W/win.rustytsc" > "$W/tunnel.rustytsc"
printf 'rustytsc ssh tunnel:s:ada@lab\nvnc security:i:2\n' >> "$W/tunnel.rustytsc"
start_server -SecurityTypes VncAuth -PasswordFile "$W/passwd" || { stop; exit 2; }
BEFORE=$PATH; PATH=$W/bin:$PATH
if start_session tunnel "$W/tunnel.rustytsc"; then
    pass "a server is reached through the tunnel, and protected as the file requires: SSH ends on its computer"
    wins | grep -qi "not encrypted" && fail "the title says that it isn't encrypted" || pass "nothing says 'not encrypted'"
    MARK=$(mark "$LOG")
    kill "$(awk '/^pid/ { p = $2 } END { print p }' "$FAKE_SSH_LOG")"
    for i in $(seq 100); do since "$LOG" "$MARK" | grep -aq "^reconnected" && break; sleep 0.1; done
    since "$LOG" "$MARK" | grep -aq "^reconnected" && pass "a tunnel that breaks is made again, and the session with it" || { fail "the tunnel broke, and the session isn't back"; tail -4 "$LOG"; }
    end_session 0
fi
stop_server
LOG=$W/tunnel-none.log
timeout 30 "$BIN/rustytsc-session" "$W/tunnel.rustytsc" --trust-file --debug=vnc < /dev/null > "$LOG" 2>&1
has "Connection failed: ada@lab can't connect to it: Connection refused" && pass "a port nobody listens on is said, and by whom" || { fail "no word of the port"; tail -3 "$LOG"; }
PATH=$BEFORE

# --- A certificate that doesn't verify (VeNCrypt, X509Vnc) ---------------------------------
make_certificate() {
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=smoke.test" -addext "subjectAltName=DNS:smoke.test" \
        -keyout "$W/key.pem" -out "$W/cert.pem" 2> /dev/null
    FINGERPRINT=$(openssl x509 -in "$W/cert.pem" -noout -fingerprint -sha256 | sed 's/^.*=//' | tr 'A-F' 'a-f')
}
SERVERS=$XDG_CONFIG_HOME/rustytsc/servers
make_certificate
start_server -SecurityTypes X509Vnc -PasswordFile "$W/passwd" -X509Cert "$W/cert.pem" -X509Key "$W/key.pem" || { stop; exit 2; }
refused cert-nobody "Connection failed: the server's certificate wasn't accepted"
OTHER=$(printf 'ab:%.0s' $(seq 32)); OTHER=${OTHER%:}
refused cert-other "certificate refused: $PLACE's certificate \(sha256 $FINGERPRINT\) isn't one --cert-fingerprint names" "--cert-fingerprint=sha256:$OTHER"
# Named by --cert-fingerprint: nobody is asked, and nothing is kept.
if start_session cert-named "$W/win.rustytsc" "--cert-fingerprint=sha256:$FINGERPRINT"; then
    pass "a certificate --cert-fingerprint names is taken, with nobody asked"
    wins | grep -q "^127.0.0.1 - Remote Desktop Connection|" && ! has "not encrypted" && pass "inside TLS nothing says 'not encrypted'" || fail "the title or the log says 'not encrypted' inside TLS: $(wins)"
    grep -q "	certificate	" "$SERVERS" 2> /dev/null && fail "and it was written to $SERVERS" || pass "and it isn't remembered"
    end_session 0
fi
# Asked on a terminal: shown, accepted for always.
exec 9< <(printf 'vnc\n%s\n' "$PASSWORD")
on_terminal cert-asked 90 --answer "Connect anyway?" "a" -- --credentials-fd=9
exec 9<&-
if signed_in cert-asked; then
    has "tty: The identity of the remote computer 127.0.0.1:$VNC_PORT cannot be verified." && has "tty:   sha256:  $FINGERPRINT" && pass "the certificate is shown, with its fingerprint" || { fail "the question doesn't show the certificate"; grep -a "^tty:" "$LOG" | head -8; }
    has "tty:   subject: " && grep -a "tty:   subject: " "$LOG" | grep -q "smoke.test" && pass "and its subject" || fail "no subject shown"
    grep -aq "CHANGED" "$LOG" && fail "it is said to have changed" || pass "nothing says it changed"
    grep -qx "vnc	$PLACE	certificate	$(echo "$FINGERPRINT" | tr -d ':')" "$SERVERS" 2> /dev/null && pass "accepted for always: it is in the list of remembered servers" || { fail "not remembered in $SERVERS"; cat "$SERVERS" 2>&1 | head -3; }
    [ "$(stat -c %a "$SERVERS" 2> /dev/null)" = 600 ] && pass "the list is the user's alone (0600)" || fail "the list's mode is $(stat -c %a "$SERVERS" 2>&1)"
    end_session 0
fi
if start_session cert-kept "$W/win.rustytsc"; then
    has "the certificate is the one remembered for this server" && pass "the next session isn't asked about it" || fail "signed in, but not by the remembered certificate"
    end_session 0
fi
refused cert-public "Connection failed: the server's certificate wasn't accepted" /public
# Another certificate at the same place: a warning, and what was remembered.
OLD=$FINGERPRINT
stop_server
make_certificate
start_server -SecurityTypes X509Vnc -PasswordFile "$W/passwd" -X509Cert "$W/cert.pem" -X509Key "$W/key.pem" || { stop; exit 2; }
refused cert-changed-nobody "Connection failed: the server's certificate wasn't accepted"
LOG=$W/cert-changed.log
python3 "$ROOT/tests/smoke/pty-run.py" "$LOG" 60 --answer "Connect anyway?" "n" -- "$BIN/rustytsc-session" "$W/win.rustytsc" --trust-file --debug=vnc
rc=$?
has "tty: WARNING: its certificate CHANGED since the last connection." && has "tty:   previous sha256: $OLD" && has "tty:   sha256:  $FINGERPRINT" && pass "a changed certificate is asked about with a warning and both fingerprints" || { fail "no warning for the changed certificate"; grep -a "^tty:" "$LOG" | head -8; }
[ "$rc" = 1 ] && has "the server's certificate wasn't accepted" && pass "answered no: not connected (exit 1)" || fail "answered no: exit $rc"
grep -qx "vnc	$PLACE	certificate	$(echo "$OLD" | tr -d ':')" "$SERVERS" && pass "and the one remembered stays" || fail "the list changed on a no"
stop_server

# --- A key nothing vouches for (RA2) --------------------------------------------------------
openssl genrsa -out "$W/rsa.pem" 2048 2> /dev/null
start_server -SecurityTypes RA2 -PasswordFile "$W/passwd" -RSAKey "$W/rsa.pem" || { stop; exit 2; }
refused key-nobody "Connection failed: the server's key wasn't accepted"
exec 9< <(printf 'vnc\n%s\n' "$PASSWORD")
on_terminal key-asked 90 --answer "Connect anyway?" "y" -- --credentials-fd=9
exec 9<&-
if signed_in key-asked; then
    has "tty: The identity of the remote computer 127.0.0.1:$VNC_PORT cannot be verified: nothing vouches for its key." && has "tty:   RSA key, 2048 bits" && grep -aqE "^tty:   sha1:    ([0-9a-f]{2}:){19}[0-9a-f]{2}$" "$LOG" && grep -aqE "^tty:   sha256:  ([0-9a-f]{2}:){31}[0-9a-f]{2}$" "$LOG" \
        && pass "the key is shown, with both fingerprints" || { fail "the question doesn't show the key"; grep -a "^tty:" "$LOG" | head -8; }
    wins | grep -q "^127.0.0.1 - Remote Desktop Connection|" && pass "RSA-AES: nothing says 'not encrypted'" || fail "the title: $(wins)"
    grep -q "	key	" "$SERVERS" && fail "accepted once, and remembered all the same" || pass "accepted once: not remembered"
    end_session 0
fi
refused key-again "Connection failed: the server's key wasn't accepted"

stop_server

# --- TLS without a certificate (VeNCrypt's TLSVnc, as TigerVNC offers it by itself) ----------
start_server -AcceptSetDesktopSize=0 -SecurityTypes TLSVnc,VncAuth -PasswordFile "$W/passwd" || { stop; exit 2; }
# The server was known by a certificate, and now shows nothing: not without a yes.
refused tls-known "Connection failed: the connection to $PLACE isn't protected, and wasn't accepted"
rm -f "$SERVERS"
if start_session tls "$W/win.rustytsc"; then
    grep -aq "TLSVnc" "$W/xvnc.log" && pass "offered TLSVnc beside VNC authentication, the session takes TLSVnc" || { fail "the server's log names no TLSVnc:"; grep -ai "security type" "$W/xvnc.log" | tail -3; }
    has "vnc: this session is encrypted, with a server that doesn't show who it is" && pass "the log says the session is encrypted, and the server not checked" || fail "no word in the log on a server nobody checked"
    wins | grep -q "^127.0.0.1 - Remote Desktop Connection|" && ! has "not encrypted" && pass "and nothing says 'not encrypted'" || fail "the title or the log says 'not encrypted' inside TLS: $(wins)"
    sleep 1.5
    window_box
    picture tls
    check "inside TLS the picture is the server's" $PIX "$W/tls.ppm" near $(box 410 310 690 490) $RED 6 0.95
    XM=$(mark "$W/xev.log")
    tap $(at 120 150)
    sleep 1
    since "$W/xev.log" "$XM" | grep -A3 "^ButtonPress" | grep -q "root:(120,150)" && pass "and a click arrives" || fail "inside TLS: no ButtonPress at 120,150 on the server"
    end_session 0
fi
# On a terminal: the password's question says it, before anything is typed.
on_terminal tls-asked 60 --answer "Password:" "$PASSWORD" --answer "Remember this password" "n" -- /prompt
if signed_in tls-asked; then
    has "tty: This connection is encrypted, but the server doesn't show who it is" && ! has "tty: This connection is not encrypted" && pass "the password's question says the server isn't checked" || { fail "the question before the password:"; grep -a "^tty:" "$LOG" | head -6; }
    end_session 0
fi
stop_server

# --- Keys by scancode ------------------------------------------------------------------------
# A server that goes by the key pressed (Xvnc with RawKeyboard, as QEMU does for its
# guest): the same key of the French keyboard is the "q" of the server's own layout.
start_server -AcceptSetDesktopSize=0 -SecurityTypes VncAuth -PasswordFile "$W/passwd" -RawKeyboard=1 || { stop; exit 2; }
if start_session raw "$W/win.rustytsc"; then
    sleep 1.5
    window_box
    tap $(at 120 150)
    sleep 0.5
    VK_SYMBOLS='pc+fr+inet(evdev)' typed "a server that takes scancodes gets the key that was pressed, whatever it types here" "+q -q " +16 -16
    typed "and a key of our own layout, the same" "+Shift_L +B -B -Shift_L " +42 m1 +48 -48 m0 -42
    end_session 0
fi
stop_server

# --- Sizes: the desktop follows the window, where the server takes a size -------------------
start_server -SecurityTypes VncAuth -PasswordFile "$W/passwd" || { stop; exit 2; }
# As sway makes a new window, as large as the output: the desktop takes that size, and
# is shown pixel for pixel.
if start_session tiled "$W/win.rustytsc"; then
    desk_is "${SWAY_W}x${SWAY_H}" 10 "the desktop takes the window's size once the server says it can"
    has "vnc: the server took the size we asked for: ${SWAY_W}x${SWAY_H}, 1 screen(s)" && pass "and the trace says so" || fail "no word in the trace on the size taken"
    sleep 1
    window_box
    DW=$SWAY_W DH=$SWAY_H
    picture tiled
    check "the red rectangle is where the server has it, pixel for pixel" $PIX "$W/tiled.ppm" near $(box 410 310 690 490) $RED 6 0.95
    check "and the desktop's colour is all over the new size" $PIX "$W/tiled.ppm" near $(box 800 610 $(( SWAY_W - 10 )) $(( SWAY_H - 10 ))) $BLUE 6 0.99
    DW=800 DH=600
    end_session 0
fi
stop_server
start_server -SecurityTypes VncAuth -PasswordFile "$W/passwd" || { stop; exit 2; }
# From here on the session's windows float: their size is theirs to choose.
swaymsg "for_window [app_id=\"$APP_ID\"] floating enable" > /dev/null
# No size asked for: the desktop keeps its own, and the window takes it.
if start_session own "$W/win.rustytsc"; then
    sleep 2
    window_box
    [ "$WW $WH" = "$DW $DH" ] && pass "with no size asked for, the window takes the desktop's (${WW}x$WH)" || fail "the window is ${WW}x$WH, the desktop ${DW}x$DH"
    [ "$(desk)" = "${DW}x${DH}" ] && ! has "the size we asked for" && pass "and nothing is asked of the server" || fail "the desktop is $(desk), or a size was asked for"
    # The window resized (as a user drags its edge): the desktop follows.
    swaymsg "[app_id=\"$APP_ID\"] resize set 900 700" > /dev/null
    desk_is 900x700 10 "the window resized: the desktop follows"
    swaymsg "[app_id=\"$APP_ID\"] fullscreen enable" > /dev/null
    desk_is "${SWAY_W}x${SWAY_H}" 10 "full screen: the desktop is the output's size"
    swaymsg "[app_id=\"$APP_ID\"] fullscreen disable" > /dev/null
    desk_is 900x700 10 "and back in its window, the window's again"
    end_session 0
fi
# A size asked for in the file: the window's, then the desktop's. (The server kept 900x700.)
printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\ndesktopwidth:i:1024\ndesktopheight:i:640\n' "$VNC_PORT" > "$W/sized.rustytsc"
if start_session sized "$W/sized.rustytsc"; then
    desk_is 1024x640 10 "a size asked for in the file is asked of the server"
    has "the desktop can take a size: asking for 1024x640" && pass "once the server says it takes one" || fail "no line on the size asked for at the start"
    wait_win "\|[0-9]+ [0-9]+ 1024 640\|" 5 && pass "and the window has that size" || fail "the window: $(wins)"
    end_session 0
fi
# In the app's tab (the test host): the desktop follows the tab's size, and the tab's
# keys arrive as what they type there (the E key typed as an e with an acute accent).
if [ -x "$BIN/examples/hostprobe" ]; then
    XM=$(mark "$W/xev.log")
    LOG=$W/tab.log
    timeout 60 "$BIN/examples/hostprobe" "$BIN/rustytsc-session" 12 1000x640,880x660 --pointer 120,150 --keys 30:0x61,18:0xe9 -- \
        "$W/win.rustytsc" --trust-file --credentials-fd=9 --debug=vnc 9< <(printf 'vnc\n%s\n' "$PASSWORD") < /dev/null > "$LOG" 2>&1 &
    TAB_PID=$!
    : > "$W/tab-sizes.txt"
    while kill -0 "$TAB_PID" 2> /dev/null; do desk >> "$W/tab-sizes.txt"; sleep 0.3; done
    wait "$TAB_PID"
    has "signed in to the remote computer" && pass "in a tab: signed in" || { fail "in a tab: no sign-in"; tail -5 "$LOG"; }
    grep -qx 1000x640 "$W/tab-sizes.txt" && pass "the desktop takes the tab's size (1000x640)" || fail "the desktop never was 1000x640: $(sort -u "$W/tab-sizes.txt" | tr '\n' ' ')"
    [ "$(tail -1 "$W/tab-sizes.txt")" = 880x660 ] && pass "and its next one (880x660)" || fail "the desktop ended at $(tail -1 "$W/tab-sizes.txt"), not 880x660"
    grep -a "Scaling(" "$LOG" | tr -d '\n' | grep -q "Scaling(Stretch).*Scaling(Resize)" && pass "the app is told the desktop is scaled, then that it follows the tab" || { fail "what the app was told of the scaling:"; grep -a "Scaling(\|Capabilities" "$LOG"; }
    got=$(xkeys "$XM")
    [ "$got" = "+a -a +eacute -eacute " ] && pass "the tab's keys arrive as what they type ($got)" || fail "the tab's keys: xev saw '$got', not '+a -a +eacute -eacute '"
    grep -aq "session exited: exit status: 0" "$LOG" && pass "and the session ends when the app says so (exit 0)" || { fail "the tab's session didn't end with 0"; tail -3 "$LOG"; }
else
    skip "no hostprobe (scripts/cargo.sh build -p hostproto --examples): the tab's sizes and keys"
fi

stop_server

# --- Settings: looking only, the picture and the pointer, no GPU, a file from elsewhere ------
# (The windows float: with no size asked for, each takes the desktop's.)
start_server -SecurityTypes VncAuth -PasswordFile "$W/passwd" || { stop; exit 2; }
# file_with NAME LINE...: $W/NAME.rustytsc, the server's address and those lines.
file_with() {
    local name=$1
    shift
    { printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\n' "$VNC_PORT"; printf '%s\n' "$@"; } > "$W/$name.rustytsc"
}
# point LX LY: the pointer to the desktop's (LX, LY) in the window, no button.
point() { timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(at "$1" "$2") 272 0; }
# Looking only: the picture comes, and nothing of ours goes. (And "Exact" for the
# picture's quality: to the bit, whatever the connection.)
file_with look "vnc view only:i:1" "vnc quality:i:10"
if start_session look "$W/look.rustytsc"; then
    has "; the picture to the bit; the pointer" && pass "\"Exact\" in the file: every picture to the bit, whatever the connection" || fail "the trace doesn't say that every picture is to the bit"
    has "vnc: view only: nothing typed, clicked or copied here is sent" && pass "a session that only looks says so in the log" || fail "no word in the log on looking only"
    wins | grep -q "View only - 127.0.0.1 - Remote Desktop Connection|" && pass "and in the window's title" || fail "the title doesn't say it: $(wins)"
    sleep 1
    window_box
    picture look
    check "looking only: the desktop shows" $PIX "$W/look.ppm" near $(box 410 310 690 490) $RED 6 0.95
    XM=$(mark "$W/xev.log")
    tap $(at 120 150)
    kb +30 -30
    sleep 1
    since "$W/xev.log" "$XM" > "$W/look-xev.txt"
    grep -qE "^(Button|Key|Motion|Enter)" "$W/look-xev.txt" && { fail "a click or a key reached the server:"; grep -E "^(Button|Key|Motion|Enter)" "$W/look-xev.txt" | sort | uniq -c; } || pass "a click and a key in the window: nothing arrives on the server"
    swaymsg "[app_id=\"$APP_ID\"] resize set 900 700" > /dev/null
    sleep 2
    [ "$(desk)" = "${DW}x${DH}" ] && ! has "asking for" && ! has "the size we asked for" && pass "the window resized: the desktop keeps its size, and nothing is asked" || fail "looking only, the desktop is $(desk), or a size was asked for"
    if declare -F xclip > /dev/null; then
        window_box
        tap $(at 500 100)
        sleep 0.5
        xclip set "from the server 3" 6 &
        CLIP_PID=$!
        for _ in $(seq 25); do wl-paste -l 2> /dev/null | grep -q "^application/x-rustytsc-remote-" && break; sleep 0.2; done
        got=$(timeout 5 wl-paste -n 2> /dev/null)
        [ "$got" = "from the server 3" ] && pass "looking only: text copied on the server still pastes here" || fail "pasted here: '$got', not the server's text"
        wait "$CLIP_PID" 2> /dev/null
        printf 'from here 4' | wl-copy
        sleep 1.5
        got=$(xclip get)
        [ "$got" != "got: 'from here 4'" ] && ! has "our clipboard is asked for" && pass "and text copied here stays here" || fail "our text reached the server: \"$got\""
    fi
    end_session 0
fi
# Without the GPU: the same steps, drawn on the session's own copy of the desktop.
if start_session shm "$W/win.rustytsc" --renderer=shm; then
    sleep 1
    window_box
    point 600 100
    sleep 0.5
    picture shm
    check "without the GPU: the desktop's colour fills the window" $PIX "$W/shm.ppm" near $(box 0 0 $DW $DH) $BLUE 6 0.70
    check "the red rectangle is where the server has it" $PIX "$W/shm.ppm" near $(box 410 310 690 490) $RED 6 0.95
    XM=$(mark "$W/xev.log")
    tap $(at 120 150)
    sleep 1
    since "$W/xev.log" "$XM" | grep -A3 "^ButtonPress" | grep -q "root:(120,150)" && pass "a click arrives where the window was clicked" || fail "without the GPU: no ButtonPress at 120,150 on the server"
    swaymsg "[app_id=\"$APP_ID\"] resize set 900 700" > /dev/null
    desk_is 900x700 10 "the window resized: the desktop follows, without the GPU too"
    sleep 1.5
    window_box
    DW=900 DH=700
    picture shm2
    check "and its picture at the new size is the server's" $PIX "$W/shm2.ppm" near $(box 410 310 690 490) $RED 6 0.95
    check "all over the new size" $PIX "$W/shm2.ppm" near $(box 800 610 890 690) $BLUE 6 0.99
    DW=800 DH=600
    end_session 0
    has "rendering with EGL" && fail "--renderer=shm, and the session drew with the GPU" || pass "the session drew without the GPU"
    has "without the GPU" && fail "the session spoke of ending for want of a GPU: $(grep -a 'without the GPU' "$LOG")" || pass "no word of a GPU missed"
fi
# A file from elsewhere: what --check says of it, and the question before it connects.
file_with elsewhere "vnc view only:i:1" "vnc shared:i:0" "vnc allow none:i:1" "drivestoredirect:s:*" "authentication level:i:0" "gatewayhostname:s:gw.example"
"$BIN/rustytsc-session" "$W/elsewhere.rustytsc" --check < /dev/null > "$W/check.txt" 2>&1
grep -qx "Remote computer: $PLACE (VNC)" "$W/check.txt" && grep -qx "Requests access to: Clipboard" "$W/check.txt" && ! grep -qE "Drives|Gateway|certificate checks" "$W/check.txt" \
    && pass "--check names the VNC server, and of what the file asks only what VNC has" || { fail "--check of a VNC file from elsewhere:"; cat "$W/check.txt"; }
grep -q "^View only: " "$W/check.txt" && grep -q "^Not shared: " "$W/check.txt" && grep -q '^Ignored: "vnc allow none"' "$W/check.txt" && grep -q "^Untrusted: .*Asks before connecting" "$W/check.txt" \
    && pass "and says what its own settings do: view only, not shared, no sign-in ignored" || { fail "--check on the file's own settings:"; cat "$W/check.txt"; }
"$BIN/rustytsc-session" "$W/elsewhere.rustytsc" --trust-file --check < /dev/null 2>&1 | grep -q '^WARNING: connects to a server that asks for no sign-in' && pass "trusted, the file's \"no sign-in will do\" is a warning" || fail "--check --trust-file has no warning on vnc allow none"
LOG=$W/consent.log
python3 "$ROOT/tests/smoke/pty-run.py" "$LOG" 60 --answer "Allow which?" "1" --answer "Connect to 127.0.0.1?" "y" --answer "Don't ask again" "n" -- \
    "$BIN/rustytsc-session" "$W/elsewhere.rustytsc" --credentials-fd=9 --debug=vnc 9< <(printf 'vnc\n%s\n' "$PASSWORD") &
SPID=$!
if signed_in consent; then
    pass "a file from elsewhere connects once the user says so"
    has "tty: Remote computer: $PLACE (VNC)" && has "tty:   1. Clipboard" && ! has "tty:   2. " && pass "the question names the server, and offers the clipboard alone" || { fail "the question before connecting:"; grep -a "^tty: " "$LOG" | head -12; }
    has "vnc: view only" && has "the clipboard the server's, here" && pass "what the file says of looking only holds, with the clipboard that was allowed" || { fail "the file's settings after the question:"; grep -a "vnc: " "$LOG" | head -6; }
    end_session 0
fi
# --forget: the password kept for this server and port goes, and the next session has none.
out=$("$BIN/rustytsc-session" "$W/win.rustytsc" --forget < /dev/null 2>&1)
[ "$out" = "Removed the saved credentials for the VNC server $PLACE." ] && pass "--forget removes the password kept for the server and its port" || fail "--forget said: $out"
LOG=$W/forgotten.log
setsid timeout 60 "$BIN/rustytsc-session" "$W/win.rustytsc" --trust-file --debug=vnc < /dev/null > "$LOG" 2>&1
rc=$?
! has "signed in to the remote computer" && ! has "with the saved password" && pass "and the next session, with nobody to ask, has none to sign in with (exit $rc)" || { fail "after --forget the session still signed in"; tail -3 "$LOG"; }
# The pointer in the server's shape, drawn here: what a connection has unless its file
# says otherwise. Xvnc's desktop starts with no pointer of its own, so its root window
# is given one, and then another: each is seen here, where our pointer is. That it is
# ours, and not in the server's picture: once our pointer is out of the window (the
# server's stays where it was), none is left. A picture of a headless output can't tell
# otherwise: our pointer is drawn into its frames, with grim's -c and without. With the
# GPU and without. (Last on this server: its pointer stays.)
shapes() { grep -ac "^cursor: [0-9.]* s: new " "$LOG"; }
# new_shape COUNT: a shape more than COUNT has arrived, within 5 s.
new_shape() {
    local i
    for i in $(seq 25); do [ "$(shapes)" -gt "$1" ] && return 0; sleep 0.2; done
    return 1
}
# The desktop is the size the sessions above left it: places are counted in it.
desk_size() { IFS=x read -r DW DH <<< "$(desk)"; }
# out_of_window: our pointer beside the session's window, on nothing of ours.
out_of_window() { timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(( WX > 20 ? WX - 10 : WX + WW + 10 )) $(( WY + 10 )) 272 0; }
for how in "" --renderer=shm; do
    name=shape${how:+-shm}
    start_session "$name" "$W/win.rustytsc" --debug=cursor $how || continue
    sleep 1
    window_box
    desk_size
    n=$(shapes)
    on_x xsetroot -cursor_name pirate
    point 560 130
    point 600 100
    new_shape "$n" && grep -aqE "^cursor: [0-9.]+ s: show [0-9]+, shown" "$LOG" && pass "${how:+without the GPU: }the server's pointer shape arrives, and is the one shown" \
        || { fail "${how:+without the GPU: }no shape from the server, or it isn't shown"; grep -a "^cursor:" "$LOG" | tail -4; }
    sleep 0.5
    grim -c -t ppm -o HEADLESS-1 "$W/$name-c.ppm"
    check "the pointer is seen here, where ours is" $PIX "$W/$name-c.ppm" far $(box 580 80 640 140) $BLUE 12 12
    n=$(shapes)
    on_x xsetroot -cursor_name heart
    new_shape "$n" && pass "another pointer on the server is a new shape here" || fail "no new shape after the server's pointer changed"
    sleep 0.5
    grim -c -t ppm -o HEADLESS-1 "$W/$name-c2.ppm"
    check "and the pointer seen here is the new one" $PIX "$W/$name-c2.ppm" differs $(box 580 80 640 140) "$W/$name-c.ppm" 12 20
    out_of_window
    sleep 2
    picture "$name"
    check "our pointer out of the window, none is left: the server's picture has no pointer in it" $PIX "$W/$name.ppm" near $(box 580 80 640 140) $BLUE 12 1.0
    end_session 0
done
# The picture as JPEG, the pointer drawn by the server, the clipboard kept apart. The
# server's pointer (the last one above) is in its picture now: it stays where it was
# when ours is out of the window.
file_with plain "vnc quality:i:5" "vnc local cursor:i:0" "redirectclipboard:i:0"
if start_session plain "$W/plain.rustytsc"; then
    has "vnc: the sign-in whatever the server offers; the picture as JPEG where the server likes, quality 5 of 9; the pointer drawn by the server, into the picture; the clipboard not shared" && pass "the file's quality, pointer and clipboard are the session's" || { fail "the trace on the picture, the pointer and the clipboard:"; grep -a "vnc: the picture" "$LOG"; }
    sleep 1
    window_box
    desk_size
    point 560 130
    point 600 100
    sleep 1
    picture plain
    check "with a quality asked for, the picture is the server's still" $PIX "$W/plain.ppm" near $(box 410 310 690 490) $RED 12 0.95
    out_of_window
    sleep 2
    picture plain-out
    check "the server draws its pointer into the picture: it stays there with ours out of the window" $PIX "$W/plain-out.ppm" far $(box 580 80 640 140) $BLUE 12 12
    has "the clipboard is ready" && fail "the clipboard was made ready, though it isn't shared" || pass "a clipboard that isn't shared is never made ready"
    end_session 0
fi
# A JPEG picture on the GPU: the session hands the GPU the picture's own planes (its
# brightness, and its colours as the picture holds them, halved or whole), and the GPU
# fills in and converts. Against the same picture from a session that draws without a
# GPU, which gets pixels from the decoder: the two are one picture. (Nearly: the server
# encodes the picture anew for each session, and not always cut into the same
# rectangles, so a pixel here and there differs by a little more than a rounding. A
# colour plane read half a pixel off, or the wrong weights, would move every edge.)
# A still picture of many colours, for the server to send as JPEG; TigerVNC halves the
# colours both ways at quality 2 and across at 5 (and sends them whole from 6 on, and
# for the small rectangles of either: all three kinds come).
if command -v ffmpeg > /dev/null && command -v ffplay > /dev/null; then
    ffmpeg -loglevel error -y -f lavfi -i "testsrc2=size=320x240:rate=1" -frames:v 1 "$W/still.png"
    on_x_bg SDL_VIDEODRIVER=x11 ffplay -loglevel error -noborder -left 40 -top 40 "$W/still.png" > /dev/null 2>&1 &
    FILM_PID=$!
    sleep 2
    for quality in 2 5; do
        [ $quality = 2 ] && halved=2x2 || halved=2x1
        file_with "jpeg$quality" "vnc quality:i:$quality"
        for how in "" --renderer=shm; do
            name=jpeg$quality${how:+-shm}
            start_session "$name" "$W/jpeg$quality.rustytsc" --debug=frames $how || continue
            # The picture has come when a step as large as it has (the GPU's log says).
            [ -n "$how" ] || smoke_wait "$LOG" "frames: .*(planes|upload) #0 (3[0-9][0-9]|[4-9][0-9][0-9])x" 10 || fail "$name: no picture came"
            sleep 1
            window_box
            desk_size
            out_of_window
            sleep 0.5
            picture "$name"
            kinds=$(grep -ao "planes #0 [0-9x+]* colours 1:[0-9]x[0-9]" "$LOG" | sed 's/.*colours //' | sort | uniq -c | sort -rn | awk '{ printf "%s%s (%s)", sep, $2, $1; sep = ", " }')
            if [ -z "$how" ]; then
                [[ "$kinds" == *"1:$halved"* ]] && pass "quality $quality: the GPU gets the JPEG pictures as their planes, a colour sample to pixels $kinds" || { fail "quality $quality: no JPEG picture went to the GPU as planes with a colour sample to $halved pixels (${kinds:-none})"; grep -a "frames:" "$LOG" | tail -3 | cut -c1-300; }
            else
                [ -z "$kinds" ] && pass "quality $quality: a session without a GPU gets pixels" || fail "quality $quality: planes for a session without a GPU ($kinds)"
            fi
            end_session 0
        done
        check "quality $quality: the GPU's picture of the JPEG is the one decoded on the CPU" python3 "$ROOT/tests/smoke/grid.py" "$W/jpeg$quality.ppm" same $(at 40 40) "$W/jpeg$quality-shm.ppm" $(at 40 40) 320 240 8 0.999
        check "quality $quality: and it is the picture, not the desktop behind it" $PIX "$W/jpeg$quality.ppm" far $(box 40 40 360 280) 32 80 128 40 20000
    done
    # (Gone before anything clicks where it stood.)
    kill "$FILM_PID" 2> /dev/null
    wait "$FILM_PID" 2> /dev/null
    FILM_PID=
    sleep 0.5
elif [ -n "${SMOKE_REQUIRE_FFMPEG:-}" ]; then
    fail "JPEG on the GPU: no ffmpeg and ffplay for a picture, where SMOKE_REQUIRE_FFMPEG requires them"
else
    skip "JPEG on the GPU: no ffmpeg and ffplay for a picture"
fi
# H.264 (the Open H.264 encoding): a film from the strict test server, which has the
# encoding where TigerVNC's server hasn't. Its frames are decoded as RDP's H.264 is
# and drawn from their planes; the picture is held against the film's last frame as
# ffmpeg decodes it, its planes made colours by the standards' own figures
# (tests/smoke/yuv.py): every pixel, within a rounding. That takes the decoder's
# planes; the weights and the range the stream names for its colours (none, which is
# BT.601's in video's range; then BT.709's over the whole range: read by the other
# standard or range, one pixel in twenty is the same); and where the colour samples
# stand (ffmpeg's own colours of the same frame are held against it too, more
# loosely: its samples stand elsewhere unless told, and it rounds its own way).
# One frame and two frames to a rectangle in turn. The server stops at the first
# thing a client does that the texts don't allow, so the whole session's conduct is
# checked by the way.
# And the sharp filter: this server takes no size, so a larger window shows its
# desktop enlarged. Each pixel drawn is then the mean, by area, of the desktop's
# pixels under it (four exact copies of each at twice the size). The server's
# pattern has another colour in every pixel, which plain bilinear filtering would
# blur into its neighbours all over.
if command -v ffmpeg > /dev/null && ffmpeg -hide_banner -encoders 2> /dev/null | grep -q libx264; then
    FILM_PORT=$(( VNC_PORT + 2 ))
    printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\n' "$FILM_PORT" > "$W/film.rustytsc"
    for colours in 601 709; do
        if [ $colours = 601 ]; then
            to="" said=""
        else
            to=",scale=out_color_matrix=bt709:out_range=full" said="-color_range pc -colorspace bt709 -color_primaries bt709 -color_trc bt709"
        fi
        ffmpeg -loglevel error -y -f lavfi -i "testsrc2=size=320x240:rate=10" -frames:v 12 -vf "format=yuv420p$to" $said \
            -c:v libx264 -profile:v baseline -preset fast -x264-params "aud=1:keyint=250:bframes=0" -f h264 "$W/reel$colours.h264"
        # The decoder's planes as they are, and the colours they mean; then ffmpeg's own.
        ffmpeg -loglevel error -y -i "$W/reel$colours.h264" -f rawvideo "$W/reel$colours.yuv"
        python3 "$ROOT/tests/smoke/yuv.py" "$W/reel$colours.yuv" 320 240 $colours "$([ $colours = 601 ] && echo video || echo full)" "$W/reel$colours.ppm" || fail "BT.$colours: no reference picture"
        ffmpeg -loglevel error -y -i "$W/reel$colours.h264" -vf "scale=in_h_chr_pos=0:in_v_chr_pos=128:flags=bilinear+full_chroma_int+accurate_rnd,format=rgb24" -update 1 "$W/reel$colours-ffmpeg.ppm"
        "$BIN/examples/film" "$FILM_PORT" "$PASSWORD" 640x480 40,40,320x240 "$W/reel$colours.h264" > "$W/reel$colours.log" 2>&1 &
        FILM_PID=$!
        smoke_wait "$W/reel$colours.log" "^listening" 5 || { fail "the server with the film didn't start: $(tail -1 "$W/reel$colours.log")"; continue; }
        updates=$(sed -n 's/.* in \([0-9]*\) updates$/\1/p' "$W/reel$colours.log")
        for how in "" --renderer=shm; do
            name=film$colours${how:+-shm}
            start_session "$name" "$W/film.rustytsc" --debug=frames $how || continue
            # The film is over when as many steps as it has updates were drawn at its place.
            for i in $(seq 50); do
                drawn=$(grep -acE "frames: .*(planes|upload) #0 320x240" "$LOG")
                [ "$drawn" -ge "${updates:-8}" ] && break
                sleep 0.2
            done
            sleep 0.5
            window_box
            DW=640 DH=480
            # (Our pointer in the output's corner: beside the window, its picture
            # reaches into the window's first columns, and all of the window is looked at.)
            timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 4 4 272 0
            sleep 0.5
            picture "$name"
            kinds=$(grep -ao "planes #0 320x240[0-9+]* colours 1:[0-9]x[0-9]" "$LOG" | sed 's/.*colours //' | sort -u | tr '\n' ' ')
            if [ -z "$how" ]; then
                [ "$drawn" = "${updates:-8}" ] && [ "$kinds" = "1:2x2 " ] && pass "BT.$colours: the film's $drawn updates go to the GPU as planes, a colour sample to 2x2 pixels" ||
                    { fail "BT.$colours: $drawn steps at the film's place, of ${updates:-8} updates, as planes of kind '$kinds'"; grep -a "frames:" "$LOG" | tail -3 | cut -c1-300; }
            else
                [ "$drawn" = "${updates:-8}" ] && [ -z "$kinds" ] && pass "BT.$colours: a session without a GPU gets the film's $drawn updates as pixels" || fail "BT.$colours: without a GPU, $drawn steps at the film's place, of ${updates:-8} updates ($kinds)"
            fi
            has "couldn't be decoded" && fail "$name: a frame of the film wasn't decoded: $(grep -a "couldn't be decoded" "$LOG" | head -1)"
            check "$name: the picture is the film's last frame, in the colours its planes mean" python3 "$ROOT/tests/smoke/grid.py" "$W/$name.ppm" same $(at 40 40) "$W/reel$colours.ppm" 0 0 320 240 3
            check "$name: and near ffmpeg's own picture of that frame" python3 "$ROOT/tests/smoke/grid.py" "$W/$name.ppm" same $(at 40 40) "$W/reel$colours-ffmpeg.ppm" 0 0 320 240 6 0.85
            if [ -z "$how" ] && [ $colours = 601 ]; then
                [ "$WW $WH" = "640 480" ] || fail "the window is ${WW}x$WH, not the desktop's 640x480"
                for size in "960 720" "1280 960"; do
                    swaymsg "[app_id=\"$APP_ID\"] resize set $size" > /dev/null
                    wait_win "\|[0-9]+ [0-9]+ $size\|" 5 || fail "the window didn't become ${size/ /x}: $(wins)"
                    sleep 1
                    read -r EX EY _ <<< "$(wins | sed 's/^[^|]*|[^|]*|//')"
                    picture "$name-${size% *}"
                    check "enlarged to ${size/ /x}: every pixel is the mean of the desktop's pixels under it" python3 "$ROOT/tests/smoke/grid.py" "$W/$name-${size% *}.ppm" enlarged "$EX" "$EY" $size "$W/$name.ppm" $WX $WY 640 480
                done
            fi
            end_session 0
        done
        check "BT.$colours: with and without a GPU, one picture" python3 "$ROOT/tests/smoke/grid.py" "$W/film$colours.ppm" same $(at 40 40) "$W/film$colours-shm.ppm" $(at 40 40) 320 240 3
        kill "$FILM_PID" 2> /dev/null
        wait "$FILM_PID" 2> /dev/null
        FILM_PID=
        played=$(grep -ac "^connection [0-9]*: played$" "$W/reel$colours.log")
        [ "$played" = 2 ] && [ "$(grep -ac "^connection" "$W/reel$colours.log")" = 2 ] && pass "BT.$colours: the strict server played the film to both sessions, and found nothing wrong in what they sent" ||
            { fail "BT.$colours: the strict server's word on the two sessions"; cat "$W/reel$colours.log"; }
    done
elif [ -n "${SMOKE_REQUIRE_FFMPEG:-}" ]; then
    fail "H.264: no ffmpeg with libx264 for a film, where SMOKE_REQUIRE_FFMPEG requires it"
else
    skip "H.264: no ffmpeg with libx264 for a film"
fi
# The server stands still under a session (stopped, not ended: nothing comes from it
# and nothing is answered, as on a link that died without a word), then goes on. The
# session notices within its nine seconds, says so over the picture, and is back on a
# new connection once the server answers, the picture the server's, the mouse ours
# again. It keeps no password: the one the runner's pipe gave (as one typed and not
# remembered) is held in the keyring for the session's length, signs it in again, and
# is gone from there when the session has ended.
# held_now: how many passwords the keyring holds for running sessions (nothing: no
# Python binding to ask it with).
held_now() { timeout 20 python3 "$ROOT/tests/smoke/held.py" 2> /dev/null; }
file_with back
if start_session back "$W/back.rustytsc"; then
    has "a connection that breaks is made again, in up to 20 attempts" && pass "the trace says a broken connection is made again" || fail "no word in the trace on a connection that breaks"
    sleep 1
    window_box
    desk_size
    # Where the notice stands, centred on the window: a strip left of the centre,
    # which is the desktop's blue without it (the red rectangle begins further right).
    NOTICE="$(( WX + WW / 2 - 200 )) $(( WY + WH / 2 - 20 )) $(( WX + WW / 2 - 60 )) $(( WY + WH / 2 + 20 ))"
    kill -STOP "$XVNC_PID"
    if smoke_wait "$LOG" "^reconnecting: attempt 1 of 20" 20; then
        pass "a server that stands still is given up, and a new connection tried"
        has "vnc: nothing came from the server for 9 seconds, nor when it was asked: the connection is taken as dead" && pass "the log says why" || { fail "no reason in the log"; grep -a "^vnc: " "$LOG" | tail -3; }
        sleep 1
        picture back-notice
        check "the window says that it is reconnecting" $PIX "$W/back-notice.ppm" far $NOTICE $BLUE 12 3000
    else
        fail "a server that stood still for 20 s wasn't given up"
        tail -4 "$LOG"
    fi
    kill -CONT "$XVNC_PID"
    if smoke_wait "$LOG" "^reconnected" 20; then
        pass "the session is back once the server goes on"
        [ "$(grep -ac "^reconnecting: attempt" "$LOG")" = 1 ] && pass "in one attempt" || fail "$(grep -ac "^reconnecting: attempt" "$LOG") attempts for a server that was there"
        [ "$(grep -ac "the server asks for a password" "$LOG")" = 2 ] && has "signed in again: a desktop of ${DW}x${DH}" \
            && has "keyring: signing in again to the VNC server $PLACE with the password held for this session" \
            && pass "signed in again with the password the keyring held for the session: nobody was asked" || { fail "the second sign-in"; grep -a "asks for\|signed in\|keyring" "$LOG" | tail -6; }
        sleep 1.5
        picture back
        check "the picture is the server's again, without the notice" $PIX "$W/back.ppm" near $NOTICE $BLUE 6 0.99
        check "and the red rectangle is where the server has it" $PIX "$W/back.ppm" near $(box 410 310 690 490) $RED 6 0.95
        XM=$(mark "$W/xev.log")
        tap $(at 120 150)
        sleep 1
        since "$W/xev.log" "$XM" | grep -A3 "^ButtonPress" | grep -q "root:(120,150)" && pass "a click arrives on the new connection" || fail "no ButtonPress at 120,150 after coming back"
    else
        fail "the session didn't come back within 20 s of the server going on"
        tail -4 "$LOG"
    fi
    HELD=$(held_now)
    end_session 0
    if [ -n "$HELD" ]; then
        [ "$HELD" = 1 ] && pass "while it ran, the keyring held one password for it" || fail "the keyring held $HELD passwords for running sessions, not 1"
        HELD=$(held_now)
        [ "$HELD" = 0 ] && pass "and none once it had ended" || fail "the session ended, and the keyring still holds $HELD password(s) for running sessions"
    elif [ -n "${SMOKE_REQUIRE_GI:-}" ]; then
        fail "what the keyring holds: Python's binding for it (gir1.2-secret-1) is missing, where SMOKE_REQUIRE_GI requires it"
    else
        skip "what the keyring holds for a running session, and after it (gir1.2-secret-1 is missing)"
    fi
fi
kill -CONT "$XVNC_PID" 2> /dev/null
# A saved password is read from the keyring again. (Saved anew first: --forget removed
# it. The session that saves it holds what was typed as well, so another one is used.)
on_terminal kept 60 --answer "Password:" "$PASSWORD" --answer "Remember this password" "y" --
if signed_in kept; then
    smoke_wait "$LOG" "keyring: saved the password for the VNC server $PLACE" 10 || { fail "the password wasn't saved again"; grep -a "keyring" "$LOG"; }
    end_session 0
fi
accept_unprotected back-asked
if NO_PIPE=1 start_session saved-back "$W/win.rustytsc"; then
    sleep 1
    kill -STOP "$XVNC_PID"
    smoke_wait "$LOG" "^reconnecting: attempt 1 of 20" 20 || { fail "saved-back: a server that stood still for 20 s wasn't given up"; tail -4 "$LOG"; }
    kill -CONT "$XVNC_PID"
    if smoke_wait "$LOG" "^reconnected" 20; then
        [ "$(grep -ac "keyring: signing in to the VNC server $PLACE with the saved password" "$LOG")" = 2 ] \
            && pass "a session signed in with a saved password reads it from the keyring again" || { fail "back, but not by the saved password"; grep -a "asks for\|signed in\|keyring" "$LOG" | tail -6; }
    else
        fail "signed in with a saved password, the session didn't come back within 20 s"
        tail -4 "$LOG"
    fi
    end_session 0
fi
kill -CONT "$XVNC_PID" 2> /dev/null
# In a sandbox (a Flatpak), with a desktop that has the Secret portal, libsecret keeps what
# secret_password_* is given in a file of the sandbox's, whatever the collection: sessions
# to 1.8.2 wrote the password they held to disk there, and its copy (default.keyring~)
# kept it once they had ended. SNAP_NAME makes libsecret do the same here.
SANDBOX=$W/sandbox
# in_sandbox COMMAND...: with libsecret as it is there, and a data folder of its own.
in_sandbox() { SNAP_NAME=rustytsc-smoke XDG_DATA_HOME="$SANDBOX" "$@"; }
if [ -z "${RT_HEADLESS_BUS:-}" ]; then
    fail "a sandbox's keyring: not on the headless environment's private bus: not touching the portal"
elif [ -z "$(held_now)" ]; then
    [ -z "${SMOKE_REQUIRE_GI:-}" ] && skip "a sandbox's keyring (gir1.2-secret-1 is missing)" || fail "a sandbox's keyring: gir1.2-secret-1 is missing, where SMOKE_REQUIRE_GI requires it"
else
    mkdir -p "$SANDBOX"
    python3 "$ROOT/tests/smoke/fake-secret-portal.py" > "$W/secret-portal.log" 2>&1 &
    SECRET_PID=$!
    smoke_wait "$W/secret-portal.log" "^ready$" 10 || fail "the stand-in portal didn't get the portal's name: $(tail -1 "$W/secret-portal.log")"
    LEFT=$(in_sandbox timeout 20 python3 "$ROOT/tests/smoke/held.py" leave 2 2> /dev/null)
    if [ "$LEFT" = 2 ] && [ "$(held_now)" = 0 ] && [ -s "$SANDBOX/keyrings/default.keyring" ] && [ -s "$SANDBOX/keyrings/default.keyring~" ]; then
        pass "in a sandbox libsecret keeps passwords in a file: two left there as an earlier version did"
        if in_sandbox start_session sandboxed "$W/back.rustytsc"; then
            smoke_wait "$LOG" "vnc: the password is held in the keyring" 5 || { fail "sandboxed: no password held"; grep -a "keyring" "$LOG"; }
            HELD="$(held_now) $(in_sandbox held_now)"
            [ "$HELD" = "1 0" ] && pass "a session there holds its password in the keyring's memory, and the file has none" || fail "in the keyring and in the sandbox's file: $HELD held, not 1 0"
            [ "$(grep -ac "keyring: removed a password an earlier version held" "$LOG")" = 2 ] && pass "what the earlier version left in the file is removed, and the log says so" || { fail "what was left in the file"; grep -a "keyring" "$LOG"; }
            end_session 0
            HELD="$(held_now) $(in_sandbox held_now)"
            [ "$HELD" = "0 0" ] && [ ! -e "$SANDBOX/keyrings/default.keyring~" ] && pass "after it neither has any, nor a copy of the file" \
                || fail "after it, in the keyring and in the file: $HELD held; $(ls "$SANDBOX/keyrings" | tr '\n' ' ')"
        fi
    else
        fail "libsecret didn't keep to a file as in a sandbox ([$LEFT] there, $(held_now) in the keyring; $(ls "$SANDBOX/keyrings" 2> /dev/null | tr '\n' ' ')): nothing checked"
    fi
    kill "$SECRET_PID" 2> /dev/null
    wait "$SECRET_PID" 2> /dev/null
    SECRET_PID=
fi
# A slow connection: a relay that lets 4 Mbit/s through (the RFB crate's example
# "slow"), and a moving picture for it to carry. The quality, left to the connection,
# goes down, and the trace says why.
if command -v ffplay > /dev/null; then
    on_x_bg SDL_VIDEODRIVER=x11 ffplay -loglevel error -noborder -left 40 -top 40 -f lavfi "mandelbrot=size=320x240:rate=15" > /dev/null 2>&1 &
    FILM_PID=$!
    echo 4000 > "$W/kbit"
    "$BIN/examples/slow" "$SLOW_PORT" "127.0.0.1:$VNC_PORT" 4000 "$W/kbit" > "$W/slow.log" 2>&1 &
    RELAY_PID=$!
    smoke_wait "$W/slow.log" "listening" 5 || fail "the relay didn't start: $(tail -1 "$W/slow.log")"
    printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\n' "$SLOW_PORT" > "$W/slow.rustytsc"
    if start_session slow "$W/slow.rustytsc"; then
        smoke_wait "$LOG" "vnc: picture quality JPEG [0-9](, compression [0-9])?: the slowest update took [0-9]+ ms to arrive" 15 \
            && pass "through 4 Mbit/s the picture's quality goes down, and the trace says why ($(grep -a "vnc: picture quality" "$LOG" | head -1 | sed 's/.*picture quality //'))" \
            || { fail "the quality didn't go down through 4 Mbit/s"; grep -a "vnc: " "$LOG" | tail -4; }
        # The window made larger, and put back while the server's word on that is still on
        # its way (the link holds what the server sends): the desktop ends at the window's
        # size, not at the size in between (docs/archive/REVIEW-2026-12-26.md, 15). The picture
        # stands still first, and what was on the link arrives: the session is then free to
        # ask at once, on a slow machine too.
        window_box
        SMALL="$WW $WH"
        [ "$(desk)" = "${WW}x$WH" ] || fail "before the window grows, the server's desktop is $(desk), the window ${WW}x$WH"
        kill -STOP "$FILM_PID"
        echo 40000 > "$W/kbit"; sleep 2; echo 0 > "$W/kbit"
        swaymsg "[app_id=\"$APP_ID\"] resize set 1200 900" > /dev/null
        desk_is 1200x900 10 "a slow link, the window made larger: the server's desktop too"
        has "the server took the size we asked for: 1200x900" && fail "its word on that is here already: the next check says nothing" || pass "its word on that still on its way, the window is put back"
        swaymsg "[app_id=\"$APP_ID\"] resize set $SMALL" > /dev/null
        sleep 1
        echo 40000 > "$W/kbit"
        smoke_wait "$LOG" "the server took the size we asked for: 1200x900" 10 || fail "no word of the server's on 1200x900"
        desk_is "${SMALL/ /x}" 10 "the server's desktop ends at the window's size"
        sleep 1
        window_box
        [ "$(desk)" = "${SMALL/ /x}" ] && [ "$WW $WH" = "$SMALL" ] && pass "and both stay there" || fail "the desktop is $(desk) then, the window ${WW}x$WH, not ${SMALL/ /x}"
        end_session 0
    fi
    kill "$FILM_PID" "$RELAY_PID" 2> /dev/null
    kill -CONT "$FILM_PID" 2> /dev/null
    FILM_PID= RELAY_PID=
elif [ -n "${SMOKE_REQUIRE_FFMPEG:-}" ]; then
    fail "the slow connection: no ffplay for a moving picture, where SMOKE_REQUIRE_FFMPEG requires it"
else
    skip "the slow connection: no ffplay for a moving picture"
fi
DW=800 DH=600
stop_server

# --- The screens of one machine, each on a port of its own ------------------------------------
# Two servers stand for a machine that shows each of its screens on a port (QEMU's
# heads): the 800x600 one, and a second of 640x480, green, with an xev of its own. One
# session joins them: a desktop of 1440x600, the screens side by side, black under the
# lower one. (Where QEMU sends what each connection gives it is docs/PROTOCOLS-PLAN.md's
# probe; two X servers are two machines, so each has a pointer of its own, as a machine
# with a tablet for each screen has.)
GREEN="32 160 64"
# on_head_bg COMMAND... &: an X client on the second server's desktop, as on_x_bg.
on_head_bg() { exec env -u WAYLAND_DISPLAY DISPLAY=":$HEAD_DISPLAY" "$@"; }
start_head() {
    env -u WAYLAND_DISPLAY Xtigervnc ":$HEAD_DISPLAY" -rfbport "$HEAD_PORT" -localhost=1 -geometry 640x480 -depth 24 \
        -desktop "second screen" -noreset -AcceptSetDesktopSize=0 -SecurityTypes VncAuth -PasswordFile "$W/passwd" -Log "*:stderr:100" > "$W/xvnc2.log" 2>&1 &
    HEAD_PID=$!
    server_up "$HEAD_PID" "$W/xvnc2.log" "$HEAD_DISPLAY" '#20a040' || { echo "the second Xvnc didn't start:"; tail -5 "$W/xvnc2.log"; return 2; }
    on_head_bg stdbuf -oL xev -geometry 200x200+20+20 > "$W/xevhead.log" 2>&1 &
    HEAD_XEV_PID=$!
    sleep 0.5
}
start_server -AcceptSetDesktopSize=0 -SecurityTypes VncAuth -PasswordFile "$W/passwd" || { stop; exit 2; }
if start_head; then
    DW=1440 DH=600
    # A tablet for each screen: what the pointer does goes to the screen it is over.
    file_with heads "vnc heads:s:$HEAD_PORT" "vnc heads tablets:i:1"
    if start_session heads "$W/heads.rustytsc"; then
        has "vnc: 2 screens of one computer, each a connection of its own: ports $VNC_PORT, $HEAD_PORT; the pointer is sent through the screen it is over" \
            && pass "two ports of one computer: a connection for each" || fail "no word in the log on the two screens' connections"
        has "vnc: 2 screens of one computer as one desktop of 1440x600" && pass "one desktop of both, side by side: 1440x600" || { fail "no desktop of 1440x600:"; grep -a "^vnc: " "$LOG" | tail -4; }
        has "127.0.0.1:$HEAD_PORT with the password of the computer's first screen" && pass "the second screen signs in with what signed the first one in, and nobody is asked" \
            || { fail "the second screen's sign-in:"; grep -a "^keyring: " "$LOG"; }
        sleep 1.5
        window_box
        picture heads
        check "the first screen's picture is at the left" $PIX "$W/heads.ppm" near $(box 240 10 790 290) $BLUE 6 0.99
        check "with its red rectangle" $PIX "$W/heads.ppm" near $(box 412 312 688 488) $RED 6 0.95
        check "the second screen's is at its right" $PIX "$W/heads.ppm" near $(box 1045 10 1430 470) $GREEN 6 0.99
        check "and under it, where it is lower than the first, nothing" $PIX "$W/heads.ppm" near $(box 810 492 1430 592) 0 0 0 6 0.99
        # A click in the second screen's xev: the desktop's (920, 150), that screen's
        # (120, 150), to the two pixels the window's scale leaves open (it is smaller
        # than the desktop).
        XM=$(mark "$W/xevhead.log")
        X1=$(mark "$W/xev.log")
        tap $(at 920 150)
        sleep 1
        since "$W/xevhead.log" "$XM" | grep -A3 "^ButtonPress" | grep -qE "root:\((11[89]|12[012]),(14[89]|15[012])\)" && pass "a click on the second screen arrives at its server, in that screen's own place" \
            || { fail "no ButtonPress at 120,150 on the second screen's server"; since "$W/xevhead.log" "$XM" | grep -A3 "^Button" | head -8; }
        since "$W/xev.log" "$X1" | grep -qE "^(Button|Motion)" && fail "the first screen's server saw the pointer too" || pass "and the first screen's server sees nothing of it"
        XEV_LOG=$W/xevhead.log typed "a key goes to the screen the pointer is over" "+a -a " +30 -30
        XM=$(mark "$W/xev.log")
        tap $(at 120 150)
        sleep 1
        since "$W/xev.log" "$XM" | grep -A3 "^ButtonPress" | grep -qE "root:\((11[89]|12[012]),(14[89]|15[012])\)" && pass "back on the first screen, a click arrives at the first server" \
            || { fail "no ButtonPress at 120,150 on the first screen's server"; since "$W/xev.log" "$XM" | grep -A3 "^Button" | head -8; }
        typed "and so does a key" "+b -b " +48 -48
        end_session 0
    fi
    # One tablet for all the screens (what a machine has unless it is set up otherwise):
    # the pointer goes to the first screen's server, as the same part of its picture as
    # it is of the whole desktop. The desktop's (1080, 250) is the first server's (600, 250).
    on_x_bg stdbuf -oL xev -root > "$W/xevroot.log" 2>&1 &
    ROOT_XEV_PID=$!
    file_with heads-one "vnc heads:s:$HEAD_PORT"
    if start_session heads-one "$W/heads-one.rustytsc"; then
        has "the pointer is sent through the first, as a place in the whole desktop (one tablet for all)" && pass "with nothing said, one tablet for all the screens" || fail "no word in the log on the one tablet"
        sleep 1.5
        window_box
        XM=$(mark "$W/xevroot.log")
        X2=$(mark "$W/xevhead.log")
        point 1080 250
        sleep 1
        since "$W/xevroot.log" "$XM" | grep -A3 "^MotionNotify" | grep -qE "root:\((59[89]|60[012]),(24[89]|25[012])\)" && pass "the pointer over the second screen goes to the first server, as its place in the whole desktop" \
            || { fail "no motion at 600,250 on the first screen's server"; since "$W/xevroot.log" "$XM" | grep -A3 "^Motion" | tail -4; }
        since "$W/xevhead.log" "$X2" | grep -qE "^(Button|Motion|Enter)" && fail "the second screen's server saw the pointer" || pass "and the second screen's server sees nothing of it"
        end_session 0
    fi
    kill "$ROOT_XEV_PID" 2> /dev/null
    # Nothing held to sign in again with (/public keeps off the keyring), and the
    # connections lost: a relay that stands still, as a server that does (20 s). Two
    # sessions through it, to wait once: one with the first screen alone, whose password is
    # typed again; and one with both screens, where a screen's sign-in asks and the other
    # one's waits its turn. That one's window is closed then: the session ends, its
    # question with it, and the other screen asks nothing (docs/archive/REVIEW-2026-12-26.md, 39).
    RP=$(( SLOW_PORT + 1 ))
    mkfifo "$W/relay-in"
    python3 "$ROOT/tests/smoke/ses-relay.py" "$RP" "$VNC_PORT" $(( RP + 1 )) "$HEAD_PORT" < "$W/relay-in" > "$W/relay.log" 2>&1 &
    RELAY_PID=$!
    exec {RELAY_IN}> "$W/relay-in"
    smoke_wait "$W/relay.log" "^listening" 5 || fail "the screens' relay didn't start: $(tail -1 "$W/relay.log")"
    printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\n' "$RP" > "$W/asked-again.rustytsc"
    { cat "$W/asked-again.rustytsc"; printf 'vnc heads:s:%s\nvnc heads tablets:i:1\n' $(( RP + 1 )); } > "$W/heads-ask.rustytsc"
    # asks LOG: the questions for a password on its terminal so far; again LOG: how often it
    # said that the password is asked for again.
    asks() { grep -ac "tty: .*Password:" "$1"; }
    again() { grep -ac "vnc: asking for the password, to sign in again: the session keeps none" "$1"; }
    FILE=$W/asked-again.rustytsc on_terminal asked-again 90 --answer "Password:" "$PASSWORD" --answer "Password:" "$PASSWORD" -- /public
    ONE_PID=$SPID ONE_LOG=$LOG
    if signed_in asked-again; then
        FILE=$W/heads-ask.rustytsc on_terminal heads-ask 90 --answer "Password:" "$PASSWORD" --answer "Password:" "$PASSWORD" -- /public
        smoke_wait "$LOG" "signed in to the remote computer|panicked" 20 || { fail "heads-ask: no sign-in"; tail -4 "$LOG"; }
        for i in $(seq 25); do [ "$(wins | wc -l)" = 2 ] && break; sleep 0.2; done
        sleep 1
        kill -STOP "$RELAY_PID"
        smoke_wait "$ONE_LOG" "^reconnecting: attempt 1 of 20" 25 && smoke_wait "$LOG" "^reconnecting: attempt 1 of 20" 5 || { fail "a relay that stood still for 20 s wasn't given up"; tail -3 "$ONE_LOG" "$LOG"; }
        kill -CONT "$RELAY_PID"
        if smoke_wait "$ONE_LOG" "^reconnected" 20; then
            [ "$(again "$ONE_LOG")" -ge 1 ] && [ "$(grep -ac 'tty: .*Password:.* \[typed' "$ONE_LOG")" = 2 ] \
                && pass "with /public nothing is held: the password is asked for again when the session comes back" || { fail "back, but not by asking for the password again"; grep -a "asking\|Password" "$ONE_LOG" | grep -av "typed" | tail -4; }
        else
            fail "asked for its password again, the session didn't come back within 20 s"
            grep -av "typed" "$ONE_LOG" | tail -4
        fi
        smoke_wait "$LOG" "vnc: asking for the password, to sign in again" 10 && pass "two screens lost: a password is asked for" || { fail "heads-ask: no question"; grep -a "^vnc\|^reconn\| vnc: " "$LOG" | tail -5; }
        sleep 1.5
        kill -0 "$SPID" 2> /dev/null || fail "heads-ask: it ended before its window was closed"
        T0=$(date +%s%N)
        swaymsg "[pid=$(pgrep -P "$SPID" | head -1)] kill" > /dev/null
        gone 0 "closing the window with the question open"
        TOOK=$(( ($(date +%s%N) - T0) / 1000000 ))
        [ "$TOOK" -le 3000 ] && pass "at once ($TOOK ms)" || fail "only after $TOOK ms"
        # (pty-run writes a question that got no answer at the end.)
        [ "$(asks "$LOG")" = 3 ] && pass "and the other screen asked nothing: two passwords typed at first, one question open" || { fail "$(asks "$LOG") questions on its terminal, not 3:"; grep -a "^tty" "$LOG"; }
        LOG=$ONE_LOG SPID=$ONE_PID
        end_session 0
    fi
    exec {RELAY_IN}>&-
    kill -CONT "$RELAY_PID" 2> /dev/null
    kill "$RELAY_PID" 2> /dev/null
    RELAY_PID=
    DW=800 DH=600
else
    fail "the second screen's server didn't start: the screens of one machine not checked"
fi
stop_server

# --- Several monitors -------------------------------------------------------------------------
# Two outputs, the second smaller. From here on the pointer goes by the layout (hover and
# click of tests/smoke/outputs.sh).
source "$ROOT/tests/smoke/outputs.sh"
GREEN="32 160 64"
GREY="96 96 96"
start_server -SecurityTypes VncAuth -PasswordFile "$W/passwd" || { stop; exit 2; }
# start_multi NAME FILE: a full-screen session over the outputs, signed in. Sets SPID, LOG.
start_multi() {
    LOG=$W/$1.log
    setsid timeout 120 "$BIN/rustytsc-session" "$2" --trust-file --credentials-fd=9 --debug=vnc,frames \
        9< <(printf 'vnc\n%s\n' "$PASSWORD") < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    if ! smoke_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 30 || ! grep -aq "signed in to the remote computer" "$LOG"; then
        fail "$1: no sign-in"; tail -5 "$LOG"; return 1
    fi
}
# two_windows WHAT: a full-screen window of the session on each of the two outputs.
two_windows() {
    if wait_wins 2 "\|1\|" 10 "$APP_ID" && [ "$(wins_out "$APP_ID" | cut -d'|' -f1 | sort | tr '\n' ' ')" = "$(printf '%s\n' HEADLESS-1 "$OUT2" | sort | tr '\n' ' ')" ]; then
        pass "$1"
    else
        fail "$1: the windows are: $(wins_out "$APP_ID" | tr '\n' ' ')"
    fi
}
# multi_file KEY PORT: a full-screen session over several monitors ("use multimon" or
# "span monitors") with the server at that port, in $W/KEY.rustytsc.
multi_file() { printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:2\n%s:i:1\ndisplayconnectionbar:i:0\n' "$2" "$1" > "$W/${1// /-}.rustytsc"; }
if smoke_outputs MAIN:1600x1000@0,0 OUT2:1280x800@1600,0; then
    hover 800 500
    # A server that takes a layout: ours, one screen for each of our monitors.
    multi_file "use multimon" "$VNC_PORT"
    if start_multi ours "$W/use-multimon.rustytsc"; then
        desk_is 2880x1000 10 "the server's desktop becomes our two monitors, side by side"
        has "monitors: asking the server for 2 monitor(s), 2880x1000 in all" && smoke_wait "$LOG" "monitors: 2 monitor\(s\), 2880x1000 desktop" 5 \
            && pass "asked once the server said it takes a layout, and in force once it has the size" || { fail "the layout's lines aren't in the log"; grep -a "monitors" "$LOG"; }
        has "vnc: the server took the size we asked for: 2880x1000, 2 screen(s): 1600x1000 at 0,0; 1280x800 at 1600,0" && pass "the server has our two screens, each where its monitor is" \
            || { fail "the server's screens:"; grep -a "screen(s)" "$LOG" | tail -3; }
        [ "$(on_x xrandr -q 2> /dev/null | grep -cE ' connected.* (1600x1000\+0\+0|1280x800\+1600\+0)')" = 2 ] && pass "and its own tools say so (xrandr)" || { fail "xrandr on the server:"; on_x xrandr -q | grep " connected"; }
        two_windows "a full-screen window on each of our monitors"
        # The whole desktop drawn at its new size is the new picture, mostly one colour
        # as it is: the old one isn't held any longer.
        smoke_wait "$LOG" "frames: hold released" 5
        has "frames: hold released, the whole desktop drawn anew" && ! has "frames: hold released after" && pass "the new size's first whole picture is shown at once" \
            || { fail "the picture was held after the new size:"; grep -a "frames: hold" "$LOG"; }
        # Something to see and to click on the second screen.
        on_x_bg xmessage -geometry 300x200+1800+200 -bg '#20a040' -fg '#20a040' -buttons "" " " > /dev/null 2>&1 &
        XMSG2_PID=$!
        on_x_bg stdbuf -oL xev -geometry 200x200+1800+500 > "$W/xev2.log" 2>&1 &
        XEV2_PID=$!
        sleep 1.5
        smoke_shot ours-1 HEADLESS-1 1
        smoke_shot ours-2 "$OUT2" 1
        check "the first monitor shows the first screen, pixel for pixel" $PIX "$W/ours-1.ppm" near 410 310 690 490 $RED 6 0.95
        check "the second shows the second" $PIX "$W/ours-2.ppm" near 210 210 490 390 $GREEN 6 0.95
        XM=$(mark "$W/xev2.log")
        click $(( 1600 + 300 )) 600
        since "$W/xev2.log" "$XM" | grep -A3 "^ButtonPress" | grep -q "root:(1900,600)" && pass "a click on the second monitor arrives on the second screen" \
            || { fail "no ButtonPress at 1900,600 on the server"; since "$W/xev2.log" "$XM" | grep -A3 "^ButtonPress" | grep -o "root:([0-9,]*)" | head -3; }
        end_session 0
        kill "$XMSG2_PID" "$XEV2_PID" 2> /dev/null
    fi
    stop_server

    # A server whose desktop is its own (tests/smoke/rfb-fixed.py): two screens, 800x500
    # and 640x400, which it tells of and lets nobody change.
    FIXED_PORT=$(( VNC_PORT + 1 ))
    python3 "$ROOT/tests/smoke/rfb-fixed.py" "$FIXED_PORT" > "$W/fixed.log" 2>&1 &
    FIXED_PID=$!
    smoke_wait "$W/fixed.log" "^listening" 5 || { fail "the server with a desktop of its own didn't start"; cat "$W/fixed.log"; }
    multi_file "use multimon" "$FIXED_PORT"
    multi_file "span monitors" "$FIXED_PORT"
    if start_multi theirs "$W/use-multimon.rustytsc"; then
        smoke_wait "$LOG" "monitors: the remote desktop keeps its own layout" 10
        has "monitors: asking the server for 2 monitor(s), 2880x1000 in all" && grep -q "^asked for 2880x1000 in 2 screen(s): refused" "$W/fixed.log" \
            && has "monitors: the server didn't take our layout; its desktop stays as it is" && pass "a server that takes no layout is asked, says no, and its desktop stays" \
            || { fail "no word on the layout refused"; grep -a "monitors" "$LOG"; cat "$W/fixed.log"; }
        has "monitors: the remote desktop keeps its own layout; each of its screens is on one of 2 monitor(s) here: 800x500 at 0,0; 640x400 at 800,0" \
            && pass "each of its two screens goes on one of our monitors" || { fail "the layout taken from its screens:"; grep -a "monitors" "$LOG"; }
        two_windows "a full-screen window on each monitor"
        sleep 1.5
        [ "$(grep -c "^asked for" "$W/fixed.log")" = 1 ] && pass "and it isn't asked again" || { fail "asked more than once:"; grep "^asked for" "$W/fixed.log"; }
        smoke_shot theirs-1 HEADLESS-1 1
        smoke_shot theirs-2 "$OUT2" 1
        # Each screen at twice its size: the red rectangle's 200,150 to 500,350, and the
        # green one's 100,100 to 400,300 of the second screen.
        check "the first monitor shows the first screen, scaled to the monitor" $PIX "$W/theirs-1.ppm" near 410 310 990 690 $RED 6 0.95
        check "and nothing of the second" $PIX "$W/theirs-1.ppm" near 1010 10 1590 990 $BLUE 6 0.99
        check "the second shows the second screen" $PIX "$W/theirs-2.ppm" near 210 210 790 590 $GREEN 6 0.95
        check "all of it, and no more" $PIX "$W/theirs-2.ppm" near 810 10 1270 790 $GREY 6 0.99
        # The second monitor's 300,600 is the second screen's 150,300: the desktop's 950,300.
        XM=$(mark "$W/fixed.log")
        click $(( 1600 + 300 )) 600
        since "$W/fixed.log" "$XM" | grep -qE "^button 1 at 9(49|50|51),(299|300|301)$" && pass "a click on the second monitor arrives where its screen has it" \
            || { fail "no button pressed at 950,300 on the server:"; since "$W/fixed.log" "$XM"; }
        # A monitor less: nothing to spread any more, so one window shows the desktop;
        # the monitor back, each screen has one again.
        smoke_unplug OUT2
        smoke_wait "$LOG" "monitors: .*the remote desktop shows in one window" 10 && wait_wins 1 "^HEADLESS-1\|" 10 "$APP_ID" \
            && pass "with one monitor left, one window shows the whole desktop" || { fail "after unplugging:"; grep -a "monitors" "$LOG" | tail -3; wins_out "$APP_ID"; }
        if smoke_outputs MAIN:1600x1000@0,0 OUT2:1280x800@1600,0; then
            two_windows "and with the monitor back, a window on each again"
        else
            fail "the second output didn't come back"
        fi
        end_session 0
    fi
    # Spanning: the whole 1440x500 picture cut over the two monitors, of one size now,
    # half each.
    smoke_outputs MAIN:1600x1000@0,0 OUT2:1600x1000@1600,0 || fail "the second output didn't take its new size"
    hover 800 500
    if start_multi span "$W/span-monitors.rustytsc"; then
        smoke_wait "$LOG" "monitors: the remote desktop keeps its own layout" 10
        has "monitors: the remote desktop keeps its own layout; its picture spans 2 monitor(s) here: 720x500 at 0,0; 720x500 at 720,0" \
            && pass "spanning: the picture is cut over our monitors as they lie" || { fail "the span's layout:"; grep -a "monitors" "$LOG"; }
        two_windows "a full-screen window on each monitor, spanning"
        sleep 1.5
        smoke_shot span-1 HEADLESS-1 1
        smoke_shot span-2 "$OUT2" 1
        # 720 of the picture on 1600: the red rectangle's 200..500 is at 444..1111, the
        # green one's 900..1200 is the second half's 180..480, at 400..1066.
        check "the first half on the first monitor" $PIX "$W/span-1.ppm" near 456 310 1100 690 $RED 6 0.95
        check "the second half on the second" $PIX "$W/span-2.ppm" near 412 210 1055 590 $GREEN 6 0.95
        check "down to what lies under its second screen" $PIX "$W/span-2.ppm" near 200 820 1590 990 0 0 0 6 0.99
        end_session 0
    fi
    stop_fixed
    # A machine's two screens (the two servers again), each on one of our monitors.
    if [ -n "${HEAD_PID:-}" ] && start_server -AcceptSetDesktopSize=0 -SecurityTypes VncAuth -PasswordFile "$W/passwd"; then
        FIRST=$(desk)
        printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:2\nuse multimon:i:1\ndisplayconnectionbar:i:0\nvnc heads:s:%s\nvnc heads tablets:i:1\n' "$VNC_PORT" "$HEAD_PORT" > "$W/heads-multi.rustytsc"
        hover 800 500
        if start_multi heads-multi "$W/heads-multi.rustytsc"; then
            smoke_wait "$LOG" "monitors: the remote desktop keeps its own layout" 10
            has "monitors: the remote desktop keeps its own layout; each of its screens is on one of 2 monitor(s) here: $FIRST at 0,0; 640x480 at ${FIRST%x*},0" \
                && pass "each of the machine's screens goes on one of our monitors" || { fail "the layout taken from the machine's screens:"; grep -a "monitors" "$LOG"; }
            two_windows "a full-screen window on each monitor, one for each screen"
            sleep 1.5
            smoke_shot heads-1 HEADLESS-1 1
            smoke_shot heads-2 "$OUT2" 1
            check "the first monitor shows the first screen" $PIX "$W/heads-1.ppm" near 10 10 1590 990 $BLUE 6 0.70
            check "the second shows the second screen" $PIX "$W/heads-2.ppm" near 810 10 1590 990 $GREEN 6 0.99
            # The second screen fills its monitor: the monitor's (300, 250) is the
            # screen's (120, 120).
            XM=$(mark "$W/xevhead.log")
            click $(( 1600 + 300 )) 250
            since "$W/xevhead.log" "$XM" | grep -A3 "^ButtonPress" | grep -qE "root:\((11[89]|12[012]),(11[89]|12[012])\)" && pass "a click on the second monitor arrives at the second screen's server" \
                || { fail "no ButtonPress at 120,120 on the second screen's server"; since "$W/xevhead.log" "$XM" | grep -A3 "^Button" | head -8; }
            # A key held while the pointer goes to the other monitor, and the keyboard with
            # it: the server that has the press gets the release, the other one hears
            # nothing of the key (docs/archive/REVIEW-2026-12-26.md, 38). Then the other way.
            crossed() {
                local what=$1 from=$2 to=$3 key=$4 letter=$5 x=$6 y=$7 mf mt i got=
                mf=$(mark "$from") mt=$(mark "$to")
                kb "+$key"
                hover "$x" "$y"
                sleep 0.5
                kb "-$key"
                # (A server repeats a key that is held: only how it ends counts.)
                for i in $(seq 25); do got=$(xkeys "$mf" "$from"); [[ $got == "+$letter "*"-$letter " ]] && break; sleep 0.2; done
                [[ $got == "+$letter "*"-$letter " ]] && pass "$what: released on the server that got it (${got% })" || fail "$what: its server saw '$got'"
                got=$(xkeys "$mt" "$to")
                [[ $got == *"$letter "* ]] && fail "$what: the other server saw '$got'" || pass "$what: and the other server hears nothing of it"
            }
            crossed "a key held from the second screen to the first" "$W/xevhead.log" "$W/xev.log" 30 a 200 200
            crossed "and one from the first to the second" "$W/xev.log" "$W/xevhead.log" 48 b $(( 1600 + 300 )) 250
            XEV_LOG=$W/xevhead.log typed "the next key goes to the screen the pointer is over" "+c -c " +46 -46
            end_session 0
        fi
        stop_server
    else
        fail "the two servers aren't both there: a machine's screens on our monitors not checked"
    fi
    smoke_one_output
else
    fail "no second output: several monitors not checked"
fi
stop_head

[ "$FAILED" = 0 ] && echo "vnc-smoke: all passed" || echo "vnc-smoke: FAILED"
if [ "${1:-}" = --keep ] && [ "$FAILED" = 0 ]; then
    trap - EXIT
    echo "kept: sway on $WAYLAND_DISPLAY, logs in $W"
fi
exit "$FAILED"
