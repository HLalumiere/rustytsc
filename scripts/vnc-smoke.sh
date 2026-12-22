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
#     layout), and Caps Lock turning the server's lock once, on and off;
#   - text copied on either side can be pasted on the other;
#   - sizes: a server that takes none has its desktop scaled to the window, and the
#     session says why; one that does gets the window's size once it says so, and again
#     when the window's size changes or it goes full screen; a size asked for in the file
#     is the window's and the desktop's; without one the desktop keeps its own; in the
#     app's tab (hostprobe, the test host) the desktop follows the tab, and the tab's
#     keys arrive as what they type;
#   - closing the window ends the session with exit 0; a server that goes away ends it
#     with a sentence; a port nobody listens on fails with one, and exit 1;
#   - a session that isn't encrypted says so: in the log, in the password's question and
#     in the window's title;
#   - the sign-in: a wrong password from the runner's pipe is the server's "no" (exit 1);
#     typed on a terminal (tests/smoke/pty-run.py), a wrong one is asked for again on a
#     new connection, and the right one is remembered in the keyring where the user says
#     so, for the next session to sign in with nobody asked;
#   - a certificate that doesn't verify (VeNCrypt's X509Vnc) and a key nothing vouches
#     for (RA2): refused with nobody to ask; shown and asked about on a terminal;
#     remembered where the user says so, and then not asked about; refused when it isn't
#     one --cert-fingerprint names; asked about with a warning when it changed.
#
# Usage: scripts/vnc-smoke.sh [--keep]
#   It runs itself inside tests/smoke/headless-env.sh. Build first:
#   scripts/cargo.sh build -p rustytsc-session -p hostproto --bins --examples. Logs and pictures in /tmp/rt-vnc
#   (SMOKE_DIR). Needs tigervnc-standalone-server (Xtigervnc, vncpasswd), xsetroot,
#   xmessage, xev, xdpyinfo, grim, openssl, and wl-clipboard and Python with GTK 4 for the clipboard checks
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
for tool in grim swaymsg python3 vncpasswd xsetroot xmessage xev xdpyinfo stdbuf openssl; do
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
# its own, its questions answered in order (pty-run.py). In the background: sets SPID
# and LOG. The runner's pipe is passed on when descriptor 9 is open.
on_terminal() {
    local name=$1 secs=$2 answers=()
    shift 2
    while [ "$1" != -- ]; do answers+=("$1"); shift; done
    shift
    LOG=$W/$name.log
    python3 "$ROOT/tests/smoke/pty-run.py" "$LOG" "$secs" "${answers[@]}" -- "$BIN/rustytsc-session" "$W/win.rustytsc" --trust-file --debug=vnc "$@" &
    SPID=$!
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
# xkeys MARK: the keys xev saw since MARK, in a line: "+a -a +Shift_L +B -B -Shift_L ".
# Those the server sent: an event with key code 0 is xev's own input method saying what
# a dead key and a letter made (see composed).
xkeys() {
    since "$W/xev.log" "$1" | awk '/^Key(Press|Release) event/ { ev = ($1 == "KeyPress") ? "+" : "-" }
        /keycode 0 \(keysym 0x/ { next }
        /\(keysym 0x/ { s = $0; sub(/^.*\(keysym 0x[0-9a-f]+, /, "", s); sub(/\).*$/, "", s); printf "%s%s ", ev, s }'
}
# typed WHAT WANT STEPS...: the keyboard's steps arrive at xev as WANT (see xkeys), within
# 5 s. With VK_SYMBOLS set, on a keyboard of its own with that layout.
typed() {
    local what=$1 want=$2 m i got=
    shift 2
    m=$(mark "$W/xev.log")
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
    end_session 0
    grep -aqF -e "wrong123" -e "$PASSWORD" "$LOG" && grep -av "typed \"" "$LOG" | grep -aqF -e "wrong123" -e "$PASSWORD" && fail "a password is in the log beyond what was typed" || pass "no password in the log beyond the typing"
fi
# The next session: nobody to ask, and nobody asked.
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
    has "the server closed the connection" || has "ended" && pass "the end is the server's, in the log" || fail "nothing in the log says the server ended it"
fi

# --- Nobody listening ----------------------------------------------------------------------
LOG=$W/nobody.log
timeout 60 "$BIN/rustytsc-session" "$W/win.rustytsc" --trust-file < /dev/null > "$LOG" 2>&1
rc=$?
[ "$rc" = 1 ] && pass "a port nobody listens on: exit 1" || fail "a port nobody listens on: exit $rc, not 1"
has "Connection failed: no connection to 127.0.0.1, port $VNC_PORT: nothing listens there" && pass "and says so in a sentence" || { fail "no sentence for it"; tail -3 "$LOG"; }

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
    [ -e "$SERVERS" ] && fail "and it was written to $SERVERS" || pass "and nothing is remembered for it"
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

[ "$FAILED" = 0 ] && echo "vnc-smoke: all passed" || echo "vnc-smoke: FAILED"
if [ "${1:-}" = --keep ] && [ "$FAILED" = 0 ]; then
    trap - EXIT
    echo "kept: sway on $WAYLAND_DISPLAY, logs in $W"
fi
exit "$FAILED"
