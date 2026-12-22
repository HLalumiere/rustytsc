#!/usr/bin/env bash
# Smoke test for VNC sessions: rustytsc-session against TigerVNC's Xvnc on this machine,
# in a headless sway, driven through a virtual keyboard and pointer and checked from its
# log, pictures of the output (tests/smoke/pix.py) and what an X client on the server's
# desktop saw (xev's log). No remote computer.
#
# The server's desktop is 800x600: one colour all over (#205080), a red rectangle
# (xmessage, 300x200 at 400,300) and xev's window (200x200 at 20,20), which writes down
# every pointer move, button and key that reaches it.
#
# What it checks (docs/PROTOCOLS-PLAN.md, V3):
#   - a VNC connection named by its address (vnc://) signs in and shows the server's
#     desktop in the session's window, pixel for pixel where the server put it;
#   - the pointer and its buttons arrive where the window was clicked;
#   - text copied on either side can be pasted on the other;
#   - closing the window ends the session with exit 0; a server that goes away ends it
#     with a sentence; a port nobody listens on fails with one, and exit 1.
#
# Usage: scripts/vnc-smoke.sh [--keep]
#   It runs itself inside tests/smoke/headless-env.sh. Build first:
#   scripts/cargo.sh build -p rustytsc-session. Logs and pictures in /tmp/rt-vnc
#   (SMOKE_DIR). Needs tigervnc-standalone-server (Xtigervnc, vncpasswd), xsetroot,
#   xmessage, xev, grim, and wl-clipboard and Python with GTK 4 for the clipboard checks
#   (skipped without them). Without Xtigervnc the whole script is skipped.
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

command -v Xtigervnc > /dev/null || { skip "no Xtigervnc on this machine (tigervnc-standalone-server): nothing checked"; exit 0; }
[ -x "$BIN/rustytsc-session" ] || { echo "$BIN/rustytsc-session is missing: scripts/cargo.sh build -p rustytsc-session"; exit 2; }
for tool in grim swaymsg python3 vncpasswd xsetroot xmessage xev stdbuf; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

# on_x COMMAND...: an X client on the server's desktop (and nowhere near sway).
on_x() { env -u WAYLAND_DISPLAY DISPLAY=":$VNC_DISPLAY" "$@"; }

stop_server() {
    [ -n "${XEV_PID:-}" ] && kill "$XEV_PID" 2> /dev/null
    [ -n "${XMSG_PID:-}" ] && kill "$XMSG_PID" 2> /dev/null
    [ -n "${XVNC_PID:-}" ] && kill "$XVNC_PID" 2> /dev/null
    XEV_PID= XMSG_PID= XVNC_PID=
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
    stop_server
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the sessions, the server and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
smoke_build_helpers || exit 2
smoke_start_sway < /dev/null || { stop; exit 2; }
smoke_watchdog 300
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
    local i
    for i in $(seq 50); do on_x xsetroot -solid '#205080' 2> /dev/null && break; sleep 0.1; done
    kill -0 "$XVNC_PID" 2> /dev/null || { echo "Xvnc didn't start:"; tail -5 "$W/xvnc.log"; return 2; }
    on_x xmessage -geometry 300x200+400+300 -bg '#a03020' -fg '#a03020' -buttons "" " " > /dev/null 2>&1 &
    XMSG_PID=$!
    on_x stdbuf -oL xev -geometry 200x200+20+20 > "$W/xev.log" 2>&1 &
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
# Sets SPID and LOG. No terminal, so a question nobody expected fails it at once.
start_session() {
    local name=$1 file=$2
    shift 2
    LOG=$W/$name.log
    setsid timeout 120 "$BIN/rustytsc-session" "$file" --trust-file --credentials-fd=9 --debug=vnc "$@" \
        9< <(printf 'vnc\n%s\n' "$PASSWORD") < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    if ! smoke_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 30 || ! grep -aq "signed in to the remote computer" "$LOG"; then
        fail "$name: no sign-in"
        tail -5 "$LOG"
        return 1
    fi
    wait_win . 10 || { fail "$name: no window"; return 1; }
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
# The window's content on the output: sets WX WY WW WH.
window_box() { IFS='| ' read -r _ _ WX WY WW WH _ <<< "$(wins | sed 's/^[^|]*|//; s/^/x|/')"; }
# at LX LY: the output's pixel for the desktop's pixel (LX, LY), in the window as it is.
at() { echo "$(( WX + $1 * WW / DW )) $(( WY + $2 * WH / DH ))"; }
# box X0 Y0 X1 Y1: the output's box for that box of the desktop.
box() { echo "$(at "$1" "$2") $(at "$3" "$4")"; }

"$BIN/rustytsc-session" --capabilities < /dev/null > "$W/capabilities.txt" 2>&1
echo "renderer: $(grep -a 'capability gpu' "$W/capabilities.txt")"

start_server -SecurityTypes VncAuth -PasswordFile "$W/passwd" || { stop; exit 2; }

# --- A desktop in a window: the picture, the pointer, keys, the end ---------------------
printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\n' "$VNC_PORT" > "$W/win.rustytsc"
if start_session win "$W/win.rustytsc"; then
    pass "a connection named by vnc:// signs in with the password"
    has "vnc: reached 127.0.0.1:$VNC_PORT" && pass "the trace names the address reached" || fail "no 'reached' line in the trace"
    has "a desktop of ${DW}x${DH}, named \"smoke desktop\"" && pass "the server's desktop is ${DW}x${DH}, by its name" || fail "the desktop's size or name isn't in the trace"
    sleep 1.5
    window_box
    echo "window: $(wins)"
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
else
    skip "the clipboard: wl-clipboard or Python's GTK 4 is missing"
fi

# --- A server that goes away ---------------------------------------------------------------
if start_session gone "$W/win.rustytsc"; then
    stop_server
    gone 0 "the server going away"
    has "the server closed the connection" || has "ended" && pass "the end is the server's, in the log" || fail "nothing in the log says the server ended it"
fi

# --- Nobody listening ----------------------------------------------------------------------
LOG=$W/nobody.log
timeout 60 "$BIN/rustytsc-session" "$W/win.rustytsc" --trust-file < /dev/null > "$LOG" 2>&1
rc=$?
[ "$rc" = 1 ] && pass "a port nobody listens on: exit 1" || fail "a port nobody listens on: exit $rc, not 1"
has "Connection failed: no connection to 127.0.0.1, port $VNC_PORT: nothing listens there" && pass "and says so in a sentence" || { fail "no sentence for it"; tail -3 "$LOG"; }

[ "$FAILED" = 0 ] && echo "vnc-smoke: all passed" || echo "vnc-smoke: FAILED"
if [ "${1:-}" = --keep ] && [ "$FAILED" = 0 ]; then
    trap - EXIT
    echo "kept: sway on $WAYLAND_DISPLAY, logs in $W"
fi
exit "$FAILED"
