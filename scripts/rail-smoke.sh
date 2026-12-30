#!/usr/bin/env bash
# Smoke test for RemoteApp and server redirection, without a remote computer:
# rustytsc-session against rt-server, our own test server on this machine
# (tests/smoke/rt-server.sh), with its RemoteApp module (tests/testserver/rt-rail.c), which
# plays the program's windows, and its redirections. Checked from the session's log, the
# server's, the headless sway's windows and their pixels (each remote window has a colour of
# its own, within a border), and a stand-in notification daemon. These are the live cases
# (tests/live/cases.toml) it stands in for, in whole or in part:
#   K16  a program that isn't on the server: no window, the session ends by itself, with a
#        message that names the program and the reason, and a status that isn't 0.
#   K10  the server's window icons reach the session, big and small.
#   K12  two windows of the program, each in its own window with its own picture; typing goes
#        to the one with the focus; one closed, the other stays and takes typing.
#   altgr  the Tab of AltGr+Tab isn't sent, a Tab by itself is (in farm's desktop, both are);
#        nor is it with local text, which keeps AltGr itself here
#   K8   in part: with the focus elsewhere here (an empty workspace) keys go to no remote
#        window, and back in it the first key typed already goes there.
#   silent  a server that doesn't say which window is active (#53): a click waits for that
#        once for each window, not every time.
#   K6   in part: a dialog has a window of its own, over its owner; it goes, and typing goes
#        to the owner again.
#   modal  a dialog that has to be answered first (#56): clicks and the wheel over its window
#        aren't sent, as they would land in the dialog; typing goes to the dialog; with it
#        gone, its window takes them again, even if the server didn't say so.
#   modeless  a dialog that leaves its window usable, whose owner is none the server tells of
#        (Word's Find and Replace): it goes out of the way of a click on that window, which
#        lands there and after that; beside the window, or away from the pointer over one as
#        large as the screen; a server that doesn't move it has the click all the same. One
#        that can be resized has the whole screen to grow into, wherever it went.
#   K2   in part: a menu shows its picture at its place over its window, as no window of its
#        own, and goes; one that would run past the screen's bottom edge shows whole over
#        it, and a click in it, or a press outside it that is let go in it, is the server's
#        at the point under the pointer.
#   pointer  off the program's windows, the server has it over none of them; not when it only
#        goes from a window to its menu.
#   K4, K5  in part: a size given here reaches the server, and a size, a maximize and a
#        restore by the server reach the window: its picture is whole at each.
#   office  what Office's windows do (#49, #51, #52): its shadow's strips aren't shown; a
#        size given here is taken while its style has lost the frame for a moment; one
#        restored in two orders isn't sent to its place at the size of a minimized one; a
#        dialog told of without its caption has a window of its own.
#   plain  (with scale) --plain-windows: neither the outline nor the account's name is drawn.
#   scale  a window taken to a screen at 125 % beside a larger one at 100 % is drawn anew by
#          the server at that scale, and back, with no frame of another size between; one
#          whose program doesn't follow is drawn at the
#        screen's pixels, not left to the compositor to enlarge: with the crisp filter as it
#        was sent, with the smooth one without ClearType's coloured fringes.
#   K13  a maximized window after a reconnect: still maximized, in the same window here, its
#        picture whole; and restore works.
#   K17  the session on another screen (locked, say): a desktop notification after about 5 s,
#        gone once the program's windows are back; none for a short switch.
#   K1   closing the last window logs the session off, and the session ends with status 0.
# And, from the review of 2026-12-26, what no live case has:
#   restart    the server's computer restarted (its windows gone): the program is started
#              again, at once when the session has another number (#22), after 5 s when it has
#              the same one; not when the session is still there, nor when the user had closed
#              the program just before (then the session is logged off). And the user signed out
#              as the connection broke, when the server refuses the session's own reconnect: the
#              next attempt comes as a new connection, and the program is started again.
#   takeover   the server keeps one session a user, and a second connection signs in: the first
#              ends saying so in words, and its windows show in the second.
#   shared     several programs in one session, over one connection, with a stand-in for the
#              app that asks for them (tests/smoke/stand-in-app.py): the session asks before it
#              connects, and doesn't when told that another one has the program; a second
#              program opens in a window with an app_id of its own; one that isn't there leaves
#              the others be; one closed leaves the others too, and the app hears it; one asked
#              for as the last window closed holds the logoff; the computer restarted, all that
#              ran is started again, and nothing the user had closed; the last one closed, the
#              session is logged off.
#   together   the same with the app itself (rustytsc): programs started at once, one of which
#              signs in for all (the first, called off, leaves it to the next); a setting
#              apart asks before a second connection; a desktop has a session with no window
#              left end first; --wait with the app running, with none,
#              and for a program that doesn't start.
#   farm       signed in, the server redirects to another: the session goes on there, in the
#              same process and window, at the size of now; keys typed before are not sent
#              there (#28), those typed after are, once. The same for a program's windows,
#              the screen having changed since the start: the second server has the monitors
#              of now (#27), and the program is started there.
# What stays live: Windows' own windows, menus and dialogs as they are; dragging, resizing by
# an edge and maximizing by the desktop (sway maximizes nothing); whether the desktop shows
# the icons (sway can't); a real lock screen; a farm with a broker.
#
#   bash scripts/rail-smoke.sh [--keep]     # --keep leaves the servers, sway and the windows
#   CASES="K16 main restart takeover shared together farm scale"     # some of them (main: every other K, one session)
# Controls, each of which must FAIL (none is part of a normal run):
#   (RAIL_PICTURES=1: together leaves a picture of the manager with the programs listed)
#   RAIL_BREAK=deaf       the server follows no message (sizes, closes): K12, K4 and K1
#   RAIL_BREAK=icons      it sends no icon: K10
#   RAIL_BREAK=screen     it shows another screen for the short switch only: K17
#   RAIL_BREAK=drop       the connection is cut where the computer restarts and where the
#                         farm redirects: restart and farm
#   RAIL_BREAK=join       the stand-in app always says that another session has the program:
#                         shared
#   RAIL_BREAK=apart      every program started in the app asks for a connection of its own:
#                         together
#
# RemoteApp needs EGL (llvmpipe does): without it, everything but the farm is skipped, or
# fails where SMOKE_REQUIRE_GPU is set (CI). Its folder is /tmp/rt-rail (SMOKE_DIR), the
# servers are on port 33930 (RT_PORT) of 127.0.0.1 and the loopback addresses after it: a
# redirection names an address and never a port. Takes about 130 s. Headless; nothing touches
# the desktop. Needs sway, grim, python3 with PyGObject, openssl, gcc.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# Inside the headless environment; --keep keeps it too (its bus, folders and sway).
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-rail}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
BREAK=${RAIL_BREAK:-}
source "$ROOT/tests/smoke/headless-sway.sh"
RT_PORT=${RT_PORT:-33930}
source "$ROOT/tests/smoke/rt-server.sh"
source "$ROOT/tests/smoke/input.sh"
source "$ROOT/tests/smoke/outputs.sh"
PIX="python3 $ROOT/tests/smoke/pix.py"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
skip() { echo "SKIP: $*"; }
CASES=${CASES:-K16 main restart takeover shared together farm scale}
for c in $CASES; do
    case $c in K16 | main | restart | takeover | shared | together | farm | scale) ;; *) echo "CASES: no case $c here (these are: K16 main restart takeover shared together farm scale)"; exit 2 ;; esac
done
want() { [[ " $CASES " == *" $1 "* ]]; }
case "$BREAK" in "" | deaf | icons | screen | drop | join | apart) ;; *) echo "RAIL_BREAK is deaf, icons, screen, drop, join or apart"; exit 2 ;; esac
[ -x "$BIN/rustytsc-session" ] || { echo "$BIN/rustytsc-session is missing: scripts/cargo.sh build -p rustytsc-session"; exit 2; }
want together && [ ! -x "$BIN/rustytsc" ] && { echo "$BIN/rustytsc is missing: scripts/cargo.sh build -p rustytsc (or CASES without together)"; exit 2; }
for tool in swaymsg grim python3 openssl gcc stdbuf; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done
python3 -c 'import gi' 2> /dev/null || { echo "python3's gi (PyGObject) is missing"; exit 2; }

SERVERS=()
# Only this run's sessions (see smoke_kill), the keyboard, the servers, the notification
# daemon and sway. Once, and whole: the signal traps run it, then the exit trap again.
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "^$BIN/rustytsc( |$)"
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "^$BIN/rustytsc-session "
    kb_stop
    smoke_kill TERM "^(timeout [0-9]+ )?$W/v[kp] "
    [ ${#SERVERS[@]} -gt 0 ] && kill "${SERVERS[@]}" 2> /dev/null
    [ -n "${NOTIFY_PID:-}" ] && kill "$NOTIFY_PID" 2> /dev/null
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the sessions, the servers and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
smoke_build_helpers || exit 2
rt_build_server || exit 2
# Every window floats at its own size, as on a desktop; the parts that run side by side
# open theirs without taking the focus (see below).
smoke_start_sway <<< "for_window [app_id=\"$APP_ID\"] floating enable" || { stop; exit 2; }
SECS=420
RT_LIFETIME=$(( SECS + 60 ))
[ "$KEEP" = --keep ] && RT_LIFETIME=3600
# One certificate for all of them: the sessions trust its fingerprint.
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$W/rt.key" -out "$W/rt.crt" -days 2 \
    -subj /CN=127.0.0.1 -addext subjectAltName=IP:127.0.0.1 2> /dev/null || { echo "openssl failed"; stop; exit 2; }
RT_FP=sha256:$(openssl x509 -in "$W/rt.crt" -noout -fingerprint -sha256 | sed 's/.*=//' | tr 'A-F' 'a-f')
smoke_watchdog "$SECS"
kb_start || { echo "vk didn't start"; stop; exit 2; }
python3 "$ROOT/tests/smoke/fake-notifications.py" > "$W/notifications.log" 2>&1 &
NOTIFY_PID=$!
rt_wait "$W/notifications.log" "^notifications ready" 10 || { echo "the stand-in notification daemon didn't start:"; cat "$W/notifications.log"; stop; exit 2; }

# --- Helpers -----------------------------------------------------------------------------

# Each session has a server of its own, NAME, in the folder $W/NAME (its log and commands,
# as rt-server.sh keeps them), on a loopback address: a server's windows outlive its
# connections, so two sessions can't share one.
declare -A ADDRESS=([main]=127.0.0.1 [none]=127.0.0.2 [restart]=127.0.0.3 [closed]=127.0.0.4
    [closed2]=127.0.0.5 [farm]=127.0.0.6 [farm2]=127.0.0.7
    [app]=127.0.0.8 [app2]=127.0.0.9 [scale]=127.0.0.10 [smooth]=127.0.0.11 [gone]=127.0.0.12 [follow]=127.0.0.13
    [taken]=127.0.0.14 [taker]=127.0.0.14 [shared]=127.0.0.15 [asks]=127.0.0.16 [together]=127.0.0.17 [alone]=127.0.0.18 [refused]=127.0.0.19 [marked]=127.0.0.20 [plain]=127.0.0.21 [local]=127.0.0.22 [restore]=127.0.0.23 [off]=127.0.0.24)
# serve NAME [OPTION...]
serve() {
    local name=$1
    shift
    mkdir -p "$W/$name" && cp "$W/rt.crt" "$W/$name/rt.crt" && mkfifo "$W/$name/rt-control" || return 2
    WLOG_FILTER=com.freerdp.core.nego:INFO timeout "$RT_LIFETIME" stdbuf -oL -eL "$RT_BIN" --port="$RT_PORT" \
        --listen="${ADDRESS[$name]}" --cert="$W/$name/rt.crt" --key="$W/rt.key" --nla --account="$RT_USER:$RT_PASSWORD" \
        --control="$W/$name/rt-control" --session=2 --log-keys "$@" > "$W/$name/rt-server.log" 2>&1 < /dev/null &
    SERVERS+=($!)
    rt_wait "$W/$name/rt-server.log" "^rt-server: (listening on|can't)" 10 && grep -aq "^rt-server: listening on" "$W/$name/rt-server.log" \
        || { echo "rt-server ($name) didn't start:"; cat "$W/$name/rt-server.log"; stop; exit 2; }
}
# at NAME COMMAND...: a function of rt-server.sh's, or one here, on that server.
at() { local W=$W/$1; shift; "$@"; }
# tell NAME COMMAND [ANSWER]: a command, and its answer by the connection.
tell() { at "$1" rt_command "$2" "^rt-server: connection [0-9]+: ${3:-rail: }" 5; }
slog() { grep -a '^rt-server: ' "$W/$1/rt-server.log"; }
# smark NAME: the server's log now; heard NAME MARK RE [SECONDS]: a line of it after MARK.
smark() { wc -l < "$W/$1/rt-server.log"; }
heard() {
    local i
    for i in $(seq $(( ${4:-5} * 10 ))); do tail -n +"$(( $2 + 1 ))" "$W/$1/rt-server.log" | grep -aqE -- "$3" && return 0; sleep 0.1; done
    return 1
}
times() { tail -n +"$(( $2 + 1 ))" "$W/$1/rt-server.log" | grep -acE -- "$3"; }
lmark() { wc -l < "$W/$1.log"; }
# said NAME RE [SECONDS] [MARK]: the session's log (0 seconds: as it is now).
said() {
    local i
    for i in $(seq $(( ${3:-5} * 10 + 1 ))); do tail -n +"$(( ${4:-0} + 1 ))" "$W/$1.log" | grep -aqE -- "$2" && return 0; sleep 0.1; done
    return 1
}
expect() {
    local what=$1
    shift
    if "$@"; then pass "$what"; else fail "$what"; fi
}
not() { ! "$@"; }
# session NAME [ARG...]: a session signed in to that server; its pid in PID[NAME].
# (As on GNOME, where the desktop may size RemoteApp's windows: sway may then too.)
declare -A PID=()
session() {
    local name=$1
    shift
    printf 'full address:s:%s:%s\r\nusername:s:%s\r\n' "${ADDRESS[$name]}" "$RT_PORT" "$RT_USER" > "$W/$name.rdp"
    XDG_CURRENT_DESKTOP=GNOME setsid "$BIN/rustytsc-session" "$W/$name.rdp" --connect-untrusted --cert-fingerprint="$RT_FP" \
        --credentials-fd=9 "$@" 9< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") < /dev/null > "$W/$name.log" 2>&1 &
    PID[$name]=$!
}
# hosted NAME ANSWER [ARG...]: the same, started by the stand-in for the app, which answers
# ANSWER when asked to join another session ("connect", say); wants NAME ID PROGRAM
# [ARGUMENTS]: the app asks for another program there; hears NAME RE [SECONDS] [MARK]: what
# the session tells it.
declare -A SESSION=()
hosted() {
    local name=$1 answer=$2 i
    shift 2
    [ "$BREAK" = join ] && answer=joined
    printf 'full address:s:%s:%s\r\nusername:s:%s\r\n' "${ADDRESS[$name]}" "$RT_PORT" "$RT_USER" > "$W/$name.rdp"
    [ -p "$W/$name.wants" ] || mkfifo "$W/$name.wants"
    XDG_CURRENT_DESKTOP=GNOME setsid python3 "$ROOT/tests/smoke/stand-in-app.py" "$W/$name.wants" "$W/$name-app.log" "$answer" -- \
        "$BIN/rustytsc-session" "$W/$name.rdp" --connect-untrusted --cert-fingerprint="$RT_FP" --credentials-fd=9 "$@" \
        9< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") < /dev/null > "$W/$name.log" 2>&1 &
    PID[$name]=$!
    for i in $(seq 50); do SESSION[$name]=$(pgrep -P "${PID[$name]}" -f "^$BIN/rustytsc-session ") && break; sleep 0.1; done
}
wants() { local name=$1; shift; echo "start $*" > "$W/$name.wants"; }
hears() { said "$1-app" "${@:2}"; }
# child PID: a process of ours still, not a pid used again (smoke_child knows only the main
# shell's, and the parts that run side by side are shells of their own).
child() { [ "$(ps -o ppid= -p "$1" 2> /dev/null | tr -d ' ')" = "$BASHPID" ]; }
# ended NAME SECONDS: the session ends by itself; its status in STATUS.
ended() {
    local i
    STATUS=
    for i in $(seq $(( $2 * 10 ))); do
        child "${PID[$1]}" || { wait "${PID[$1]}"; STATUS=$?; return 0; }
        sleep 0.1
    done
    return 1
}
# windows NAME: the session's windows in sway, one a line: "ID X Y W H FOCUSED TITLE".
windows() {
    swaymsg -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("pid") == int(sys.argv[1]):
        r = n["rect"]
        print(n["id"], r["x"], r["y"], r["width"], r["height"], "yes" if n["focused"] else "no", n["name"])
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))' "${SESSION[$1]:-${PID[$1]}}"
}
# app_id NAME TITLE: the app_id of the window whose title begins so.
app_id() { local id; id=$(window "$1" "$2" | cut -d' ' -f1); swaymsg -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("id") == int(sys.argv[1]):
        print(n["app_id"])
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))' "${id:-0}"; }
# window NAME TITLE: the line of the one whose title begins so.
window() { windows "$1" | awk -v t="$2" '{ s = $0; for (i = 0; i < 6; i++) sub(/^[^ ]+ /, "", s) } index(s, t) == 1 { print; exit }'; }
shows() { [ -n "$(window "$1" "$2")" ]; }
gone() { ! shows "$1" "$2"; }
count_is() { [ "$(windows "$1" | wc -l)" = "$2" ]; }
sized() { [ "$(window "$1" "$2" | cut -d' ' -f4-5)" = "$3" ]; }
# wm NAME TITLE COMMAND: sway's command on that window.
wm() { local id; id=$(window "$1" "$2" | cut -d' ' -f1); [ -n "$id" ] && swaymsg "[con_id=$id] $3" > /dev/null; }
# near COLOUR X Y: the pixel there in $W/shot.ppm, within 3 on each channel.
near() {
    local got r=$((16#${1:0:2})) g=$((16#${1:2:2})) b=$((16#${1:4:2}))
    got=$($PIX "$W/shot.ppm" at "$2" "$3") || return 1
    awk -v r=$r -v g=$g -v b=$b '{ d = ($1-r)^2 > 9 || ($2-g)^2 > 9 || ($3-b)^2 > 9; exit d }' <<< "$got"
}
# whole NAME TITLE COLOUR: the window's picture is the server's, all of it: its colour inside
# to 10 pixels of each edge, and its border (half the colour) 4 pixels in, at every side.
# (The outline drawn here is 2 pixels wide, and the user's name is in the middle at the top.)
whole() {
    local id x y w h c=$3 half
    read -r id x y w h _ <<< "$(window "$1" "$2")"
    [ -n "${id:-}" ] || return 1
    half=$(printf '%02X%02X%02X' $((16#${c:0:2} / 2)) $((16#${c:2:2} / 2)) $((16#${c:4:2} / 2)))
    # On one output's own picture where they have different scales (SHOT_OUT).
    grim ${SHOT_OUT:+-o "$SHOT_OUT"} -t ppm "$W/shot.ppm" || return 1
    near "$c" $((x + 10)) $((y + 10)) && near "$c" $((x + w - 11)) $((y + h - 11)) && near "$c" $((x + w / 2)) $((y + h / 2)) \
        && near "$half" $((x + 4)) $((y + h / 2)) && near "$half" $((x + w - 5)) $((y + h / 2)) \
        && near "$half" $((x + 20)) $((y + 4)) && near "$half" $((x + w / 2)) $((y + h - 5))
}
# typed CODE: a key pressed and let go on the keyboard; pressed NAME MARK CODE: the server
# got it down since, that many times.
typed() { kb "+$1" "-$1" s100; }
presses() { times "$1" "$2" "keyboard event \(flags:0x0000 code:0x$(printf '%04X' "$3")\)"; }
# altgr_tab NAME TABS: of AltGr+Tab, a Tab by itself and another key, the server hears AltGr
# and that key once each, and TABS Tabs.
altgr_tab() {
    local m
    m=$(smark "$1")
    kb +100 s50 +15 -15 s50 -100 s50 +15 -15 s50 +48 -48 s50
    heard "$1" "$m" "flags:0x8000 code:0x0030\)" 3 || return 1
    [ "$(times "$1" "$m" "keyboard event \(flags:0x0100 code:0x0038\)") $(presses "$1" "$m" 48) $(presses "$1" "$m" 15)" = "1 1 $2" ]
}
# With local text, on a keyboard with an AltGr: neither it nor its Tab is sent.
local_tab() {
    local m
    session local --app=notepad --debug=rail "--set=rustytsc local text:i:1"
    opens local || return
    kb_stop
    VK_SYMBOLS="pc+es+inet(evdev)" kb_start || { fail "altgr: the Spanish keyboard didn't start"; return; }
    wm local "Untitled - Notepad" focus
    sleep 0.5
    m=$(smark local)
    kb +100 m128 s50 +15 -15 s50 -100 m0 s50 +15 -15 s50 +28 -28 s50
    expect "altgr, local text: the key after them arrives" heard local "$m" "flags:0x8000 code:0x001C\)" 3
    expect "altgr, local text: AltGr and its Tab aren't sent, a Tab by itself is" \
        [ "$(times local "$m" "keyboard event \(flags:0x0100 code:0x0038\)") $(presses local "$m" 15)" = "0 1" ]
    kb_stop; kb_start || fail "altgr: the US keyboard didn't come back"
    wm local "Untitled - Notepad" kill
    expect "altgr, local text: the session ends" ended local 12
    expect "altgr, local text: no panic" no_panic local
}
# held_tab NAME: a Tab held since before AltGr goes up there again.
held_tab() {
    local m
    m=$(smark "$1")
    kb +15 s50 +100 s700 -15 s50 -100 s50 +48 -48 s50
    heard "$1" "$m" "flags:0x8000 code:0x0030\\)" 3 && heard "$1" "$m" "keyboard event \\(flags:0x8000 code:0x000F\\)" 1
}
# goes_to NAME CODE ID: the key reaches the server, with its window ID the active one then.
goes_to() {
    local m
    m=$(smark "$1")
    typed "$2"
    heard "$1" "$m" "code:0x$(printf '%04X' "$2")\)" 3 || return 1
    tell "$1" "rail windows" "rail: windows " || return 1
    slog "$1" | grep -a "rail: windows " | tail -1 | grep -q " $3=[^;]* active;" && [ "$(presses "$1" "$m" "$2")" = 1 ]
}
state() { tell "$1" "rail windows" "rail: windows " > /dev/null; slog "$1" | grep -a "rail: windows " | tail -1 | sed 's/.*rail: windows *//'; }
# state_is NAME RE [SECONDS]: what the server says of its windows.
state_is() { settled "${3:-3}" state_now "$1" "$2"; }
state_now() { state "$1" | grep -qE -- "$2"; }
no_panic() { ! grep -aq "panicked at" "$W/$1.log"; }
dump() { echo "--- $1: the session's log"; tail -15 "$W/$1.log"; echo "--- $1: the server's"; slog "$1" | tail -15; }

# The part's output whole once it is over: parts run side by side.
part() { "$1" > "$W/$1.out" 2>&1; }

BLUE=3060C0 GREEN=20C020 PURPLE=A03090 RED=C02020

# --- K16: a program that isn't there -------------------------------------------------------
k16() {
    session none "--app=||rustytsc-no-such-program" --debug=rail
    expect "K16: the session ends by itself" ended none 15
    expect "K16: the server was asked for it" heard none 0 'rail: exec "\|\|rustytsc-no-such-program"' 1
    expect "K16: its status isn't 0 (${STATUS:-still running})" [ "${STATUS:-0}" != 0 ]
    expect "K16: the message names the program and the reason" said none "rustytsc-no-such-program didn't start: the program wasn't found" 1
    expect "K16: no window was ever drawn" not said none "rail: window [0-9]+ drawn" 0
    expect "K16: no panic" no_panic none
}

# --- The program's windows, one session ------------------------------------------------------
main_windows() {
    local m l id
    session main --app=notepad --debug=rail
    said main "rail: window 100 drawn" 20 && settled 5 shows main "Untitled - Notepad" \
        || { fail "main: the program's window doesn't show"; dump main; return 1; }
    expect "RemoteApp: the program was started, once, and its window's picture is whole" settled 3 whole main "Untitled - Notepad" $BLUE
    expect "RemoteApp: the window has the remote one's size (640x400)" sized main "Untitled - Notepad" "640 400"
    [ "$BREAK" = deaf ] && tell main "rail deaf on"

    # K10
    [ "$BREAK" = icons ] || tell main "rail icon 100"
    expect "K10: 'the remote computer sends window icons'" said main "remoteapp: the remote computer sends window icons" 3
    expect "K10: the big icon (32x32) and the small one (16x16) came" eval 'said main "window 100: big icon RailIcon\(32x32\)" 2 && said main "window 100: small icon RailIcon\(16x16\)" 2'

    # K12, K8
    tell main "rail window 300 200,200 500x300 $PURPLE main Second - Notepad"
    settled 5 shows main "Second - Notepad"
    expect "K12: the second window has a window of its own" count_is main 2
    wm main "Second - Notepad" "move position 1000 600"
    wm main "Untitled - Notepad" "move position 100 100"
    expect "K12: each shows its own picture, whole" eval 'settled 3 whole main "Second - Notepad" $PURPLE && whole main "Untitled - Notepad" $BLUE'
    wm main "Second - Notepad" focus
    expect "K12: a key typed in the second goes to it" settled 2 goes_to main 30 300
    wm main "Untitled - Notepad" focus
    expect "K12: and one typed in the first, to that" settled 2 goes_to main 48 100
    expect "altgr: AltGr+Tab doesn't open Windows' window switcher: a Tab by itself is all that is sent" altgr_tab main 1
    expect "altgr: a Tab held since before AltGr is let go there" held_tab main
    [ "$BREAK" = deaf ] || silent
    m=$(smark main)
    swaymsg workspace 2 > /dev/null
    expect "K8: the focus elsewhere here, the server is told" heard main "$m" "rail: activate 100 off" 3
    typed 46
    expect "K8: a key typed there goes to no remote window" [ "$(presses main "$m" 46)" = 0 ]
    m=$(smark main)
    swaymsg workspace 1 > /dev/null
    typed 32
    heard main "$m" "code:0x0020\)" 3
    expect "K8: back in it, the first key typed goes there, its window active before it" \
        eval 'tail -n +$(( m + 1 )) "$W/main/rt-server.log" | grep -aoE "activate [0-9]+ on|flags:0x0000 code:0x0020" | head -2 | tr "\n" ";" | grep -q "^activate [0-9]* on;flags:0x0000 code:0x0020;"'
    m=$(smark main)
    wm main "Second - Notepad" kill
    expect "K12: closing the second asks the server to close it" heard main "$m" "rail: syscommand 300 close" 3
    expect "K12: it goes, and the first stays" eval 'settled 3 gone main "Second - Notepad" && shows main "Untitled - Notepad"'
    wm main "Untitled - Notepad" focus
    expect "K12: which still takes typing" settled 2 goes_to main 18 100

    # K6
    tell main "rail window 400 60,60 300x200 $RED dialog owner=100 Save As"
    settled 5 shows main "Save As"
    expect "K6: the dialog has a window of its own, its picture whole" settled 3 whole main "Save As" $RED
    expect "K6: the desktop is told whose it is" said main "window 400 belongs to window 100" 1
    wm main "Save As" focus
    expect "K6: typing goes to the dialog" settled 2 goes_to main 33 400
    tell main "rail delete 400"
    expect "K6: it closes, its owner stays" eval 'settled 3 gone main "Save As" && shows main "Untitled - Notepad"'
    wm main "Untitled - Notepad" focus
    expect "K6: and typing goes to its owner again" settled 2 goes_to main 34 100

    tell main "rail window 410 60,60 300x200 $RED bare owner=100 Font"
    settled 5 shows main "Font"
    expect "office: a dialog told of without its caption has a window of its own, whole" settled 3 whole main "Font" $RED
    expect "office: the desktop is told whose it is" said main "window 410 belongs to window 100" 1
    tell main "rail delete 410"
    expect "office: it closes, its owner stays" eval 'settled 3 gone main "Font" && shows main "Untitled - Notepad"'
    wm main "Untitled - Notepad" focus

    # K2
    tell main "rail window 200 60,50 200x100 $GREEN popup owner=100"
    expect "K2: the menu shows over its window, at its place, whole" settled 3 menu_shows
    expect "K2: it is no window of its own" count_is main 1
    tell main "rail delete 200"
    expect "K2: it goes, and what was under it is back" settled 3 whole_there main
    # As wide as the screen (what it is on a wider monitor: rail.rs's unit tests).
    tell main "rail window 420 0,60 ${SWAY_W}x100 $GREEN snapbar"
    expect "Snap Layouts: Windows' bar over a dragged window doesn't show" eval 'sleep 0.5; whole_there main && ! menu_shows'
    tell main "rail delete 420"
    # Nothing a server says of a menu may end the connection to the desktop.
    tell main "rail window 200 60,50 200x100 $GREEN popup owner=100"
    settled 3 menu_shows
    tell main "rail rect 200 -2147483648,2147483647 3000000000x4294967295"
    sleep 0.5
    tell main "rail delete 200"
    expect "K2: a menu of an absurd size and place harms nothing" eval 'settled 3 whole_there main && ! grep -aq "Broken pipe\|rotocol error\|reconnecting" "$W/main.log"'

    pointer_and_edge
    modal
    modeless

    # K4, K5
    m=$(smark main)
    wm main "Untitled - Notepad" "resize set 700 500"
    expect "K4: a size given here reaches the server (move to 700x500)" heard main "$m" "rail: move 100 0,0,700,500" 3
    expect "K4: which has the window at it, and its picture is whole" eval 'state_is main "100=0,0 700x500 normal" && settled 3 whole main "Untitled - Notepad" $BLUE'
    tell main "rail rect 100 0,0 520x360"
    expect "K4: a size the program takes is the window's here, whole" eval 'settled 3 sized main "Untitled - Notepad" "520 360" && settled 3 whole main "Untitled - Notepad" $BLUE'

    # Office's windows, as the server tells of them.
    l=$(lmark main)
    tell main "rail window 210 60,50 200x8 $GREEN shadow"
    sleep 1
    expect "office: a strip of a window's shadow isn't shown" eval 'strip_hidden && not said main "popup 210 " 1 "$l"'
    tell main "rail delete 210"
    m=$(smark main)
    tell main "rail style 100 passing"
    wm main "Untitled - Notepad" "resize set 600 420"
    expect "office: a size given here is taken while the style has no frame" heard main "$m" "rail: move 100 0,0,600,420" 3
    tell main "rail style 100 own"
    tell main "rail rect 100 0,0 520x360"
    settled 3 sized main "Untitled - Notepad" "520 360"
    m=$(smark main)
    tell main "rail show 100 minimized"
    tell main "rail restoring 100"
    sleep 1
    expect "office: restored, with no place told yet, it is sent nowhere" [ "$(times main "$m" 'rail: move 100 ')" = 0 ]
    tell main "rail rect 100 0,0 520x360"
    expect "office: its place told, it has its size of before, whole" eval 'settled 3 sized main "Untitled - Notepad" "520 360" && settled 3 whole main "Untitled - Notepad" $BLUE'

    # K5, K13
    id=$(window main "Untitled - Notepad" | cut -d' ' -f1)
    tell main "rail show 100 maximized"
    # What a desktop does with a window that asks to be maximized (sway does nothing).
    wm main "Untitled - Notepad" "resize set $SWAY_W $SWAY_H, move position 0 0"
    expect "K5: maximized, the picture fills the screen, whole" eval 'settled 3 sized main "Untitled - Notepad" "$SWAY_W $SWAY_H" && settled 3 whole main "Untitled - Notepad" $BLUE'
    # (KWin may refuse one at first, and does it when asked again: rail.rs, maximize_again.)
    expect "K5: a desktop that maximizes nothing is asked again, 3 times at most" \
        eval 'said main "a maximize the desktop didn.t follow is asked again" 2 && sleep 0.5 && [ "$(grep -ac "is asked again" "$W/main.log")" -le 3 ]'
    l=$(lmark main); m=$(smark main)
    tell main drop drop
    expect "K13: the connection cut, the session reconnects" said main "^reconnected" 15 "$l"
    expect "K13: the server tells its window again, maximized" eval 'heard main "$m" "rail: desktop hooked, 1 window" 5 && state_is main "100=0,0 ${SWAY_W}x${SWAY_H} maximized"'
    expect "K13: it comes back in the same window here, filling the screen, whole" \
        eval 'sleep 1; settled 3 whole main "Untitled - Notepad" $BLUE && [ "$(window main "Untitled - Notepad" | cut -d" " -f1,4,5)" = "$id $SWAY_W $SWAY_H" ]'
    expect "K13: the program wasn't started again" [ "$(times main "$m" 'rail: exec ')" = 0 ]
    m=$(smark main)
    tell main "rail show 100 normal"
    expect "K13: restored, it has its size of before, whole" eval 'settled 3 sized main "Untitled - Notepad" "520 360" && settled 3 whole main "Untitled - Notepad" $BLUE'
    wm main "Untitled - Notepad" focus
    expect "K13: and it takes typing" settled 2 goes_to main 35 100
}
# The window (640x400) at 100,100, the server's screen as large as this one.
pointer_and_edge() {
    local m l
    # vp W H STEP...: a pointer that stays when it ends (keep_pointer's).
    p() { timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" "$@"; }
    at_server() { heard main "$m" "mouse event \\(flags:$1 pos:$2\\)" "${3:-3}"; }
    keep_pointer
    tell main "cursor watch" "cursor watch on"
    m=$(smark main)
    p @300,300 s300
    expect "pointer: over the window, the server has it there" at_server 0x0800 200,200
    tell main "rail window 200 60,50 200x100 $GREEN popup owner=100"
    settled 3 menu_shows
    m=$(smark main)
    p @300,300 s50 @200,200 s400
    expect "pointer: from the window to its menu, it never left" eval 'at_server 0x0800 100,100 && sleep 0.5 && [ "$(times main "$m" "pos:1599,999")" = 0 ]'
    tell main "rail delete 200"
    m=$(smark main)
    p @300,300 s50 @1200,800 s300
    expect "pointer: off the windows, the server has it over none" at_server 0x0800 1599,999

    # Low on the screen: 300 of the window's 400 rows are on it.
    wm main "Untitled - Notepad" "move position 100 700"
    l=$(lmark main)
    tell main "rail window 200 60,250 200x150 $GREEN popup owner=100"
    expect "K2: a menu past the screen's bottom edge shows whole, at the edge" settled 3 menu_at 160 850
    # (Unless sway took longer to say than a menu waits: a busy machine.)
    expect "K2: it never showed elsewhere" eval 'tail -n +"$(( l + 1 ))" "$W/main.log" | awk "
        /popup 200 .*does it fit/ { asked = \$1 } /popup 200 shows \\(0, -100\\)/ { fits = \$1 }
        /popup 200 drawn/ && !drawn { drawn = 1; ok = fits || \$1 - asked > 0.09 } END { exit !ok }"'
    m=$(smark main)
    p @260,900 s50 c272 s200
    expect "K2: a click in it is the server's at the point under the pointer" eval 'at_server 0x9000 160,300 && at_server 0x1000 160,300'
    tell main "rail delete 200"
    # At the pointer: over it, not under it.
    p @260,940 s200
    tell main "rail window 201 160,260 200x150 $GREEN popup owner=100"
    expect "K2: one opened at the pointer goes above it" settled 3 menu_at 260 770
    m=$(smark main)
    p @300,980 s50 c272 s200
    expect "K2: a click beside it, where the server has it, is beside it there too" \
        eval 'at_server 0x9000 200,257 && at_server 0x1000 200,257 && [ "$(times main "$m" "pos:200,280")" = 0 ]'
    tell main "rail delete 201"
    p @260,940 s200
    m=$(smark main)
    p @260,940 d272 s1500 @270,800 s300 u272 s200 &
    heard main "$m" "flags:0x9000 pos:160,240" 5
    tell main "rail window 202 160,260 200x150 $GREEN popup owner=100"
    wait $!
    expect "K2: opened by a press, let go in it: the server's at the point under the pointer" at_server 0x1000 170,290
    tell main "rail delete 202"
    p @1200,200 s300
    drop_pointer
    wm main "Untitled - Notepad" "move position 100 100"
    settled 3 whole main "Untitled - Notepad" $BLUE
}
# K6: a dialog that has to be answered first. On the server it lies over its window, which takes
# no input meanwhile; here it may be anywhere, so a click on that window would be one in it.
modal() {
    local m
    clicks() { times main "$m" 'mouse event \(flags:0x9000 '; }
    wheels() { times main "$m" 'mouse event \(flags:0x0[23][0-9A-F]{2} '; }
    keep_pointer
    tell main "rail style 100 disabled"
    tell main "rail window 400 60,60 300x200 $RED dialog owner=100 Save As"
    settled 5 shows main "Save As"
    wm main "Save As" "move position 1000 500"
    wm main "Save As" focus
    expect "modal: the dialog is the server's active window" state_is main "400=[^;]* active"
    m=$(smark main)
    p @300,300 s300 c272 s200 c272 s200 v1 s500
    expect "modal: clicks and the wheel over its window stay here" eval '[ "$(clicks)" = 0 ] && [ "$(wheels)" = 0 ]'
    wm main "Untitled - Notepad" focus
    sleep 0.5
    expect "modal: the keyboard on its window, typing still goes to the dialog" settled 2 goes_to main 33 400
    m=$(smark main)
    p @1100,600 s300 c272 s300 v1 s300
    expect "modal: a click and the wheel in the dialog are the server's" eval 'at_server 0x9000 100,100 && at_server 0x1000 100,100 && [ "$(wheels)" = 1 ]'
    # Its end told, and not (yet) that its window takes input again.
    tell main "rail delete 400"
    settled 3 gone main "Save As"
    wm main "Untitled - Notepad" focus
    m=$(smark main)
    p @300,300 s300 c272 s300 v1 s300
    expect "modal: the dialog gone, its window has them at once" eval 'at_server 0x9000 200,200 && [ "$(wheels)" = 1 ]'
    tell main "rail style 100 enabled"
    expect "modal: and typing" settled 2 goes_to main 34 100
    p @1200,200 s300
    drop_pointer
}
# K6: a dialog that leaves its window usable. On the server it lies over it all the same.
modeless() {
    local m
    clicks() { times main "$m" 'mouse event \(flags:0x9000 '; }
    # after_move RECT X,Y: the dialog was sent to RECT, and one click came, at X,Y, after that.
    after_move() {
        heard main "$m" "flags:0x9000 pos:$2\\)" 3 && [ "$(clicks)" = 1 ] \
            && tail -n +"$(( m + 1 ))" "$W/main/rt-server.log" | awk -v move="rail: move 400 $1$" -v click="flags:0x9000 pos:$2" \
                '$0 ~ move && !a { a = NR } $0 ~ click && !b { b = NR } END { exit !(a && b && a < b) }'
    }
    keep_pointer
    p @1200,200 s200
    tell main "rail window 400 60,60 300x200 $RED dialog owner=4294967294 Find and Replace"
    settled 5 shows main "Find and Replace"
    wm main "Find and Replace" "move position 1000 500"
    wm main "Find and Replace" focus
    expect "modeless: the server has the dialog over its window, and active" state_is main "400=0,0 300x200 [^;]* active"
    m=$(smark main)
    p @200,200 c272 s300
    expect "modeless: a click on its window lands there, the dialog beside it by then" after_move 656,0,956,200 100,100
    expect "modeless: the window is active" state_is main "100=[^;]* active"
    expect "modeless: here the dialog is where it was, whole" \
        eval '[ "$(window main "Find and Replace" | cut -d" " -f2-5)" = "1000 500 300 200" ] && settled 3 whole main "Find and Replace" $RED'
    m=$(smark main)
    p @220,220 s100 c272 s300
    expect "modeless: out of the way, it isn't moved again" eval 'at_server 0x9000 120,120 && [ "$(times main "$m" "rail: move 400 ")" = 0 ]'
    m=$(smark main)
    p @1100,600 s200 c272 s300
    expect "modeless: a click in the dialog is the server's, where that has it" eval 'at_server 0x9000 756,100 && state_is main "400=[^;]* active"'

    # No room beside it.
    tell main "rail rect 100 0,0 ${SWAY_W}x${SWAY_H}"
    settled 3 sized main "Untitled - Notepad" "$SWAY_W $SWAY_H"
    wm main "Untitled - Notepad" "move position 0 0"
    wm main "Untitled - Notepad" focus
    m=$(smark main)
    p @700,100 c272 s300
    expect "modeless: over a window as large as the screen it goes away from the click" after_move 1300,800,1600,1000 700,100
    tell main "rail deaf on"
    m=$(smark main)
    p @1400,900 c272 s800
    expect "modeless: a server that leaves it there has the click all the same" \
        eval 'at_server 0x9000 1400,900 && [ "$(clicks)" = 1 ] && said main "window 400: the server didn.t say that it is out of the way" 0'
    # given_up: the dialog was sent somewhere three times (once more if the pointer had it sent
    # before the click), and isn't any more.
    sent() { times main "$m" "rail: move 400 "; }
    given_up() { settled 6 eval '[ "$(sent)" -ge 3 ]' && sleep 2.3 && [ "$(sent)" -le 4 ] && local n && n=$(sent) && sleep 1.3 && [ "$(sent)" = "$n" ]; }
    expect "modeless: nor is it sent there for ever" given_up
    tell main "rail deaf off"
    p @1200,200 s300
    m=$(smark main)
    p @1400,900 c272 s300
    expect "modeless: once the server moves windows again, the next click has it go first" after_move 0,0,300,200 1400,900
    p @200,150 s300
    settled 3 state_now main "400=1300,800 300x200 "
    tell main "rail deaf on"
    m=$(smark main)
    tell main "rail rect 400 1280,780 300x200"
    given_up
    tell main "rail deaf off"
    tell main "rail rect 400 1280,780 300x400"
    expect "modeless: too large for its place by then, it is taken back onto the screen, whole" state_is main "400=0,0 300x400 "
    p @1200,200 s300
    tell main "rail delete 400"
    settled 3 gone main "Find and Replace"
    # One that can be resized: from the far corner it would have no room.
    tell main "rail window 401 60,60 300x200 $RED main owner=100 Palette"
    settled 5 shows main Palette
    wm main Palette "move position 600 400"
    wm main Palette focus
    p @200,150 s300
    expect "modeless: one that can be resized goes to the far corner too" state_is main "401=1300,800 300x200 "
    p @750,500 s200 @897,597 s200 d272 s300 ~990,690,20,30 s300 u272 s300
    expect "modeless: and grows as far as it is dragged, from the near corner" state_is main "401=0,0 39[0-9]x29[0-9] "
    expect "modeless: it has that size here too, where it was" eval 'window main Palette | grep -qE " 600 400 39[0-9] 29[0-9] "'
    p @1200,200 s300
    tell main "rail delete 401"
    settled 3 gone main Palette
    tell main "rail rect 100 0,0 640x400"
    settled 3 sized main "Untitled - Notepad" "640 400"
    wm main "Untitled - Notepad" "move position 100 100"
    wm main "Untitled - Notepad" focus
    drop_pointer
    # A size given here so soon after one of the server's isn't taken (rail.rs, SIZE_SETTLES).
    sleep 0.6
    settled 3 state_now main "100=[^;]* active"
}
# menu_at X Y: a menu of 200x150 there on the screen, whole: green in a darker border.
menu_at() {
    grim -t ppm "$W/shot.ppm" || return 1
    near $GREEN $(($1 + 10)) $(($2 + 10)) && near $GREEN $(($1 + 189)) $(($2 + 139)) \
        && near 106010 $(($1 + 100)) $(($2 + 4)) && near 106010 $(($1 + 100)) $(($2 + 145)) \
        && near 106010 $(($1 + 4)) $(($2 + 75)) && near 106010 $(($1 + 195)) $(($2 + 75)) \
        && near $BLUE $(($1 + 100)) $(($2 - 10))
}
# A server that doesn't say which window is active: the first click on each window waits
# for that in vain, and goes; those after aren't held.
silent() {
    local m l unheard="the server didn't say that it is active"
    clicks() { times main "$m" 'Client sent a mouse event \(flags:0x9000 '; }
    unsaid() { tail -n +"$(( l + 1 ))" "$W/main.log" | grep -ac -- "$unheard"; }
    click() {
        local x y
        read -r _ x y _ <<< "$(window main "$1")"
        timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(( x + 150 )) $(( y + 150 )) 272 1
        # Longer than one is held.
        sleep 0.7
    }
    tell main "cursor watch" "cursor"
    tell main "rail deaf on"
    m=$(smark main); l=$(lmark main)
    click "Second - Notepad"
    click "Untitled - Notepad"
    expect "silent: a click on each window waits, and goes" eval '[ "$(clicks)" = 2 ] && [ "$(unsaid)" = 2 ]'
    m=$(smark main); l=$(lmark main)
    click "Second - Notepad"
    click "Second - Notepad"
    click "Untitled - Notepad"
    expect "silent: those after aren't held" eval '[ "$(clicks)" = 3 ] && [ "$(unsaid)" = 0 ]'
    expect "silent: each window is still asked for before its click" heard main "$m" "rail: activate 300 on" 1
    tell main "rail deaf off"
    m=$(smark main); l=$(lmark main)
    click "Second - Notepad"
    click "Untitled - Notepad"
    expect "silent: and once it answers, all is as before" eval '[ "$(clicks)" = 2 ] && [ "$(unsaid)" = 0 ] && state_is main "100=[^;]* active"'
    # Left while the input still waits: that goes first.
    tell main "rail deaf on"
    m=$(smark main)
    wm main "Second - Notepad" focus
    typed 35
    swaymsg workspace 2 > /dev/null
    heard main "$m" "rail: activate 300 off" 3
    expect "silent: what is typed in a window just before it is left reaches the server first" \
        eval 'tail -n +"$(( m + 1 ))" "$W/main/rt-server.log" | awk "/code:0x0023\)/ && !key { key = NR } /rail: activate 300 off/ && !off { off = NR } END { exit !(key && off && key < off) }"'
    tell main "rail deaf off"
    swaymsg workspace 1 > /dev/null
    wm main "Untitled - Notepad" focus
    settled 3 state_now main "100=[^;]* active"
}
menu_shows() {
    local x y
    read -r _ x y _ <<< "$(window main "Untitled - Notepad")"
    grim -t ppm "$W/shot.ppm"
    near $GREEN $((x + 70)) $((y + 60)) && near $GREEN $((x + 249)) $((y + 139)) && near 106010 $((x + 64)) $((y + 100)) \
        && near 106010 $((x + 255)) $((y + 100)) && near $BLUE $((x + 50)) $((y + 100)) && near $BLUE $((x + 270)) $((y + 100))
}
# (Where the strip would be; `whole` takes the picture.)
strip_hidden() {
    local x y
    read -r _ x y _ <<< "$(window main "Untitled - Notepad")"
    whole main "Untitled - Notepad" $BLUE && near $BLUE $((x + 160)) $((y + 54))
}
whole_there() {
    local x y
    read -r _ x y _ <<< "$(window main "Untitled - Notepad")"
    whole main "Untitled - Notepad" $BLUE && near $BLUE $((x + 160)) $((y + 100))
}

# K17 and K1, in the same session, beside the others.
main_end() {
    local t n=$W/notifications.log
    notices() { grep -c "^notify .*can't be seen here" "$n"; }
    tell main "rail desktop other"
    sleep 2
    tell main "rail desktop program"
    sleep 4.5
    expect "K17: no notification for another screen of 2 s" [ "$(notices)" = 0 ]
    t=$(date +%s%N)
    [ "$BREAK" = screen ] || tell main "rail desktop other"
    for _ in $(seq 80); do [ "$(notices)" -gt 0 ] && break; sleep 0.1; done
    t=$(( ($(date +%s%N) - t) / 1000000 ))
    expect "K17: another screen that stays: a notification says so after about 5 s ($t ms)" [ "$(notices)" = 1 -a "$t" -ge 4500 -a "$t" -lt 7000 ]
    expect "K17: the log says why" said main "remoteapp: the remote computer shows a screen that isn't the program's" 1
    expect "K17: the window stays" shows main "Untitled - Notepad"
    tell main "rail desktop program"
    expect "K17: the program's windows are back: the notification goes" rt_wait "$n" "^close $(sed -n "s/^notify \([0-9]*\) .*can't be seen here.*/\1/p" "$n" | head -1)\$" 3
    expect "K17: the log says so" said main "remoteapp: the remote computer shows the program's windows again" 2

    t=$(date +%s%N)
    wm main "Untitled - Notepad" kill
    expect "K1: the last window closed, the session ends" ended main 12
    t=$(( ($(date +%s%N) - t) / 1000000 ))
    expect "K1: within about 2 s ($t ms), with status 0 (${STATUS:-still running})" [ "$t" -lt 5000 -a "${STATUS:-}" = 0 ]
    expect "K1: the server was asked to log off" heard main 0 'rail: exec "conhost.exe" "--headless logoff.exe"' 1
    expect "K1: 'The remote session was logged off.'" said main "^The remote session was logged off\." 1
    expect "K1: the server logged off when asked" not said main "the server didn't log off" 0
    expect "main: no panic" no_panic main
}

# --- The server's computer restarts ----------------------------------------------------------
# restarts NAME NUMBER: it restarts, and its next session has that number.
restarts() { if [ "$BREAK" = drop ]; then tell "$1" drop drop; else tell "$1" "rail restart $2" "rail: restarting"; fi; }
started() { times "$1" "$2" 'rail: exec "notepad"'; }
opens() { said "$1" "rail: window 100 drawn" 20 && settled 5 shows "$1" "Untitled - Notepad" || { fail "$1: the program's window doesn't show"; dump "$1"; return 1; }; }
restart() {
    local m l t
    session restart --app=notepad --debug=rail
    opens restart || return
    m=$(smark restart); l=$(lmark restart)
    restarts restart 2
    said restart "^reconnected" 15 "$l"
    t=$(date +%s%N)
    expect "restart, the same session number: 'the program's windows are gone after the reconnect'" said restart "remoteapp: the program's windows are gone after the reconnect; waiting 5 s" 3 "$l"
    expect "restart, the same session number: the program is started again" heard restart "$m" 'rail: exec "notepad"' 8
    t=$(( ($(date +%s%N) - t) / 1000000 ))
    expect "restart, the same session number: after about 5 s ($t ms)" [ "$t" -ge 4000 -a "$t" -lt 7000 ]
    expect "restart, the same session number: its window shows, one" eval 'settled 5 shows restart "Untitled - Notepad" && sleep 0.5 && count_is restart 1'
    m=$(smark restart); l=$(lmark restart)
    restarts restart 3
    said restart "^reconnected" 15 "$l"
    t=$(date +%s%N)
    expect "restart, another session number: the program is started again" heard restart "$m" 'rail: exec "notepad"' 8
    t=$(( ($(date +%s%N) - t) / 1000000 ))
    expect "restart, another session number: at once ($t ms)" [ "$t" -lt 2000 ]
    expect "restart, another session number: 'the connection came back to a new session'" said restart "remoteapp: the connection came back to a new session" 1 "$l"
    expect "restart, another session number: its window shows, one" eval 'settled 5 shows restart "Untitled - Notepad" && sleep 0.5 && count_is restart 1'
    m=$(smark restart); l=$(lmark restart)
    tell restart drop drop
    said restart "^reconnected" 15 "$l"
    heard restart "$m" "rail: desktop hooked, 1 window" 5
    sleep 6
    expect "cut only, the session still there: the program isn't started again" [ "$(started restart "$m")" = 0 ]
    expect "cut only, the session still there: its window stays" count_is restart 1
    wm restart "Untitled - Notepad" kill
    expect "restart: the session ends with its last window, status 0" eval 'ended restart 12 && [ "$STATUS" = 0 ]'
    expect "restart: no panic" no_panic restart
}
restore() {
    local m
    session restore --app=notepad --app-args=old.txt "--set=rustytsc remoteapp restore:i:1" --debug=rail
    opens restore || return
    expect "restore: the first launch opens the file" heard restore 0 'rail: exec "notepad" "old.txt"' 1
    expect "restore: the server identifies the window" heard restore 0 'rail: application of 100 told' 3
    m=$(smark restore)
    restarts restore 3
    expect "restore: only the program comes back" heard restore "$m" 'rail: exec "notepad" ""' 15
    expect "restore: the window shows, one" eval 'settled 5 shows restore "Untitled - Notepad" && sleep 1 && count_is restore 1'
    expect "restore: one launch" [ "$(started restore "$m")" = 1 ]
    wm restore "Untitled - Notepad" kill
    expect "restore: the session ends" ended restore 12

    session off --app=notepad "--set=rustytsc remoteapp restore:i:2" --debug=rail
    opens off || return
    m=$(smark off)
    restarts off 3
    expect "restore off: the client disconnects" said off "no programs to start; disconnecting" 15
    expect "restore off: the session ends" ended off 5
    expect "restore off: a notification says why" rt_wait "$W/notifications.log" "^notify .*weren't opened again" 3
    expect "restore off: no program or logoff command" [ "$(times off "$m" 'rail: exec "')" = 0 ]
}
# The user is signed out just as the connection breaks: Windows refuses the session's own
# reconnect again and again, and lets a new connection in (seen 2026-12-29).
refused() {
    local m l
    session refused --app=notepad --debug=rail
    opens refused || return
    at refused rt_command "set refuse-tokens on" "^rt-server: control: refuse-tokens is on" 5
    m=$(smark refused); l=$(lmark refused)
    tell refused "rail restart 3" "rail: restarting"
    expect "refused: the first attempt comes with the session's token, and is refused" heard refused "$m" "comes with the token of session 2: refused" 5
    expect "refused: the next one gets in" said refused "^reconnected" 10 "$l"
    expect "refused: without the token, which was refused once" [ "$(times refused "$m" "comes with the token")" = 1 ]
    expect "refused: the log says so" said refused "^reconnecting: refused \(error info 0x3\)" 0 "$l"
    expect "refused: the program is started again, its window shows" eval 'heard refused "$m" "rail: exec \"notepad\"" 8 && settled 5 shows refused "Untitled - Notepad"'
    # The new session has a token of its own, good again.
    at refused rt_command "set refuse-tokens off" "^rt-server: control: refuse-tokens is off" 5
    m=$(smark refused); l=$(lmark refused)
    tell refused drop drop
    expect "refused: cut again, it comes back with the new session's token" eval 'said refused "^reconnected" 10 "$l" && [ "$(times refused "$m" "comes with the token of session 3")" = 1 ]'
    sleep 1
    wm refused "Untitled - Notepad" kill
    expect "refused: the session ends with its last window, status 0" eval 'ended refused 12 && [ "$STATUS" = 0 ]'
    expect "refused: no panic" no_panic refused
}
# The user closes the program, and the computer restarts before the server did anything of
# it: it isn't started again, and the session goes.
closed() {
    local name=$1 number=$2 m l
    session "$name" --app=notepad --debug=rail
    opens "$name" || return
    tell "$name" "rail deaf on"
    m=$(smark "$name"); l=$(lmark "$name")
    wm "$name" "Untitled - Notepad" kill
    heard "$name" "$m" "rail: syscommand 100 close" 3
    restarts "$name" "$number"
    said "$name" "^reconnected" 15 "$l"
    expect "closed, then restarted (session $number, was 2): the session ends, status 0" eval 'ended "$name" 14 && [ "$STATUS" = 0 ]'
    expect "closed, then restarted (session $number, was 2): the program isn't started again" [ "$(started "$name" "$m")" = 0 ]
    expect "closed, then restarted (session $number, was 2): no panic" no_panic "$name"
}
closed_same() { closed closed 2; }
closed_other() { closed closed2 3; }

# --- One session a user, and a second connection --------------------------------------------
takeover() {
    session taken --app=notepad --debug=rail
    opens taken || return
    # Another connection to the same server, for the same user.
    session taker --app=paint --debug=rail
    expect "takeover: the second connection's program shows, its picture its own" eval 'said taker "rail: window 101 drawn" 20 && settled 5 shows taker "Untitled - Paint"'
    expect "takeover: with the window of the first, whose session it is" settled 3 shows taker "Untitled - Notepad"
    expect "takeover: the first ends, by itself, and that is no failure (status 0)" eval 'ended taken 10 && [ "$STATUS" = 0 ]'
    expect "takeover: and says why, in words" said taken "The session was opened from another connection\." 1
    expect "takeover: it doesn't connect again" [ "$(times taken 0 "connection [0-9]+: from ")" = 2 ]
    wm taker "Untitled - Paint" kill
    wm taker "Untitled - Notepad" kill
    expect "takeover: the second ends with its last window, status 0" eval 'ended taker 12 && [ "$STATUS" = 0 ]'
    expect "takeover: no panic" eval 'no_panic taken && no_panic taker'
}

# --- Several programs in one session ---------------------------------------------------------
shared() {
    local m l h
    # One whose program another session has: it has nothing to do. And one that isn't to have
    # a second connection, and one whose program didn't start there.
    hosted asks joined --app=notepad
    expect "shared: a program that another session has: this one ends, status 0" eval 'ended asks 10 && [ "$STATUS" = 0 ]'
    hosted asks cancelled --app=notepad
    expect "shared: not to connect a second time: it ends, status 0" eval 'ended asks 10 && [ "$STATUS" = 0 ]'
    expect "shared: the app hears that it was called off" hears asks "^prompt: cancelled" 1
    hosted asks "failed:it did not start there" --app=notepad
    expect "shared: a program that didn't start in the other: a status that isn't 0, and why" eval 'ended asks 10 && [ "$STATUS" != 0 ] && hears asks "^prompt: ended .*it did not start there" 1'
    expect "shared: none of them connected" [ "$(times asks 0 "connection [0-9]+: from ")" = 0 ]

    # One program gone to the notification area, say, and the other one closed: the session is
    # left, not logged off, which would end the first.
    hosted asks connect --app=notepad --debug=rail --logoff-after=3
    opens asks || return
    wants asks 1 paint
    expect "shared: hidden: two programs" settled 5 count_is asks 2
    tell asks "rail show 101 hidden"
    settled 3 count_is asks 1
    wm asks "Untitled - Notepad" kill
    expect "shared: one hidden, the last one on screen closed: the session is disconnected" eval 'ended asks 12 && said asks "the last window was hidden, not closed; disconnecting" 0'
    expect "shared: and not logged off" [ "$(times asks 0 "rail: exec .conhost")" = 0 ]

    # A desktop entry for one of the programs, whose windows then have its name.
    mkdir -p "$XDG_DATA_HOME/applications"
    printf '[Desktop Entry]\nType=Application\nName=Paint there\nExec=true\n' > "$XDG_DATA_HOME/applications/$APP_ID-paint.desktop"
    hosted shared connect --app=notepad "--app-args=a b.txt" --debug=rail --logoff-after=3
    opens shared || return
    expect "shared: the session asked first: the program, the computer, the account, what differs from the usual" \
        hears shared "^prompt: join\|0\|notepad\|a b\.txt\|notepad\|${ADDRESS[shared]}:$RT_PORT\|$RT_USER\|settings:" 1
    wants shared 1 paint "c d.png"
    expect "shared: a second program opens in the session, its picture its own" eval 'settled 5 shows shared "Untitled - Paint" && settled 3 whole shared "Untitled - Paint" 209040'
    expect "shared: with its arguments, and the app hears that it started" eval 'heard shared 0 "rail: exec \"paint\" \"c d.png\"" 1 && hears shared "^host: started 1" 1'
    expect "shared: beside the first one's, over one connection" eval 'count_is shared 2 && [ "$(times shared 0 "connection [0-9]+: from ")" = 1 ]'
    expect "shared: its windows are told apart ($(app_id shared "Untitled - Paint"))" settled 3 eval '[ "$(app_id shared "Untitled - Paint")" = $APP_ID-paint ]'
    expect "shared: one without a desktop entry has ours" [ "$(app_id shared "Untitled - Notepad")" = $APP_ID ]
    wants shared 2 nothing-there
    expect "shared: one that isn't there: the app hears why" hears shared "^host: failed 2 nothing-there didn't start: the program wasn't found" 3
    sleep 1
    expect "shared: and the others stay" count_is shared 2

    wm shared "Untitled - Notepad" kill
    expect "shared: one closed, the app hears it (after about 5 s)" hears shared "^host: over 0" 8
    expect "shared: and the other stays" eval 'count_is shared 1 && shows shared "Untitled - Paint"'

    # Slower than the 3 s the session waits for before it logs off.
    tell shared "rail slow 2500"
    m=$(smark shared)
    wm shared "Untitled - Paint" kill
    settled 3 count_is shared 0
    sleep 1
    wants shared 3 notepad
    expect "shared: one asked for as the last window closed: its window comes" settled 8 shows shared "Untitled - Notepad"
    sleep 1
    expect "shared: and the session wasn't logged off" eval '[ "$(times shared "$m" "rail: exec .conhost")" = 0 ] && count_is shared 1'
    tell shared "rail slow 0"

    # The computer restarts, with a third program open and one closed before.
    wants shared 4 paint
    settled 5 shows shared "Untitled - Paint"
    hears shared "^host: over 1" 8
    m=$(smark shared); l=$(lmark shared)
    tell shared "rail restart 3" "rail: restarting"
    expect "shared: the computer restarted: both are started again, once each" \
        eval 'heard shared "$m" "rail: exec \"paint\"" 15 && heard shared "$m" "rail: exec \"notepad\"" 5 && sleep 1 && [ "$(times shared "$m" "rail: exec \"")" = 2 ]'
    expect "shared: their windows show" eval 'settled 5 shows shared "Untitled - Paint" && settled 5 shows shared "Untitled - Notepad" && count_is shared 2'
    expect "shared: with its name again" settled 3 eval '[ "$(app_id shared "Untitled - Paint")" = $APP_ID-paint ]'

    wm shared "Untitled - Notepad" kill
    wm shared "Untitled - Paint" kill
    expect "shared: the last closed, the session is logged off and ends, status 0" eval 'ended shared 12 && [ "$STATUS" = 0 ] && said shared "logging off the remote session" 0'
    expect "shared: no panic" eval 'no_panic shared && no_panic asks'
}

# --- The same with the app ---------------------------------------------------------------------
# starts ARG...: rustytsc for that server, in the background, all to one log; its pid in $!.
starts() {
    local apart=()
    [ "$BREAK" = apart ] && apart=(--set=disableconnectionsharing:i:1)
    XDG_CURRENT_DESKTOP=GNOME GDK_BACKEND=wayland setsid "$BIN/rustytsc" --session-binary="$BIN/rustytsc-session" --session-output=inherit "$W/together.rdp" \
        --connect-untrusted --cert-fingerprint="$RT_FP" --logoff-after=3 "${apart[@]}" "$@" < /dev/null >> "$W/together.log" 2>&1 &
}
# starts_entry NAME ARG...: the same for an entry of the connections directory.
starts_entry() {
    XDG_CURRENT_DESKTOP=GNOME GDK_BACKEND=wayland setsid "$BIN/rustytsc" --session-binary="$BIN/rustytsc-session" --session-output=inherit "--connect=entries/$1" \
        --cert-fingerprint="$RT_FP" --logoff-after=3 "${@:2}" < /dev/null >> "$W/together.log" 2>&1 &
}
# exits PID SECONDS: that start ends; its status in STATUS.
exits() { PID[start]=$1; ended start "$2"; }
running() { child "$1"; }
# asked: a question of the app's is on screen and has the keyboard (within 20 s: the app logs
# a question before it draws its first window). A key pressed sooner is lost.
asked() {
    local i
    for i in $(seq 100); do
        swaymsg -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("focused") and n.get("pid"):
        with open("/proc/%d/cmdline" % n["pid"], "rb") as f:
            sys.exit(f.read().split(b"\0")[0].decode() != sys.argv[1])
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))
sys.exit(1)' "$BIN/rustytsc" 2> /dev/null && { sleep 1; return 0; }
        sleep 0.2
    done
    echo "asked: no question of the app's has the keyboard"
    return 1
}
# password: the test server's, typed in the app's question.
password() { asked; type_text "$RT_PASSWORD"; key 28; }
# signed_in: how many connections signed in; is_session N: "together" is the app's session N.
signed_in() { times together 0 "connection [0-9]+: logon nla"; }
is_session() { SESSION[together]=$(tail -n +"$(( ${2:-0} + 1 ))" "$W/together.log" | sed -n "s/^session $1: started .*(pid \([0-9]*\))$/\1/p" | tail -1); [ -n "${SESSION[together]}" ]; }
# need WHAT COMMAND...: as expect; without it the rest would only wait for nothing.
need() { local what=$1; shift; if "$@"; then pass "$what"; else fail "$what"; grim -s 0.5 "$W/together-failed.png" 2> /dev/null; dump together; return 1; fi; }
together() {
    local first second third w l p
    printf 'full address:s:%s:%s\r\nusername:s:%s\r\n' "${ADDRESS[together]}" "$RT_PORT" "$RT_USER" > "$W/together.rdp"
    : > "$W/together.log"
    # Two at once: one asks for the password, and is called off; the other goes on.
    starts --app=notepad; first=$!
    said together "session 1: asks for credentials" 20 || { fail "together: no question for the password"; dump together; return; }
    starts --app=paint; second=$!
    need "together: a second program waits for the first one's sign-in" said together "session 2: waits for another session" 10 || return
    expect "together: its start is over, status 0 (the app has it)" eval 'exits $second 5 && [ "$STATUS" = 0 ]'
    asked; key 1
    need "together: the first called off, the second asks for the password" said together "session 2: asks for credentials" 10 || return
    starts --app=notepad; third=$!
    expect "together: and a third waits for that one" said together "session 3: waits for another session" 10
    password
    said together "session 2: connected" 20 || { fail "together: not connected"; dump together; return; }
    is_session 2
    need "together: both programs' windows show, in one session" eval 'settled 8 count_is together 2 && shows together "Untitled - Paint" && shows together "Untitled - Notepad"' || return
    expect "together: over one connection, with one password typed" eval '[ "$(signed_in)" = 1 ] && [ "$(grep -ac "asks for credentials" "$W/together.log")" = 2 ]'
    expect "together: the third session's process has gone" said together "session 3: exited \(status 0\)" 5

    # --wait, for one that isn't there: beside the app that runs.
    starts --wait --app=nothing-there; w=$!
    expect "together: --wait for a program that isn't there: status 1" eval 'exits $w 15 && [ "$STATUS" = 1 ]'
    expect "together: and it says why" said together "^rustytsc: nothing-there didn't start: the program wasn't found" 1
    said together "error shown: nothing-there didn't start" 3; asked; key 28
    expect "together: the others stay" count_is together 2
    wm together "Untitled - Paint" kill
    said together "session 2: its program 0 is over" 8
    starts --wait --app=paint; w=$!
    need "together: a program opens again, and --wait stays" eval 'settled 8 shows together "Untitled - Paint" && sleep 1 && running $w' || return
    wm together "Untitled - Paint" kill
    expect "together: until its windows are closed: status 0, the other one still there" eval 'exits $w 10 && [ "$STATUS" = 0 ] && count_is together 1'
    expect "together: still one connection" [ "$(signed_in)" = 1 ]

    # A setting apart.
    starts --wait --app=paint --set=audiomode:i:2; w=$!
    need "together: with another setting, the app asks before a second connection" said together "asks before a second connection \(session 2 differs in: [A-Z].*\)" 10 || return
    asked; grim -s 0.5 "$W/together-asks.png" 2> /dev/null; key 1
    expect "together: declined: nothing connects, and --wait says so with status 1" eval 'exits $w 10 && [ "$STATUS" = 1 ] && [ "$(signed_in)" = 1 ]'
    l=$(lmark together)
    starts --app=paint --set=audiomode:i:2
    said together "asks before a second connection" 10 "$l"; asked; alt 24
    need "together: agreed to: the second connection asks for its password" said together "asks for credentials" 10 "$l" || return
    password
    expect "together: and there are two" eval 'said together "session [0-9]+: connected" 20 "$l" && [ "$(signed_in)" = 2 ]'
    smoke_term "^$BIN/rustytsc( |$)"; smoke_term "^$BIN/rustytsc-session .*together\.rdp"
    unset 'SESSION[together]'

    # A desktop, right after the last window closed: the session, which would wait 30 s for
    # another program, ends first. (Windows would ask in it whether to let the desktop in, and
    # sign both out if it logs off before.) With a window open, a desktop doesn't wait: tried
    # first, and ended before its sign-in.
    l=$(lmark together)
    starts --app=notepad --logoff-after=30
    said together "asks for credentials" 20 "$l" || { fail "together: before a desktop: no question for the password"; dump together; return; }
    password
    said together "session 1: connected" 20 "$l"
    is_session 1 "$l"
    need "together: a program, before a desktop" settled 8 shows together "Untitled - Notepad" || return
    starts
    expect "together: a desktop beside a program's window doesn't wait" said together "session 2: asks for credentials" 8 "$l"
    expect "together: nor is that session to end" not said together "ends first" 0 "$l"
    p=${SESSION[together]}
    is_session 2 "$l" && kill -TERM "${SESSION[together]}"
    said together "session 2: exited" 8 "$l" || fail "together: that desktop goes on"
    # (The program's windows again, from here on.)
    SESSION[together]=$p
    l=$(lmark together)
    # (That server's windows outlive its connections: the ones from before are here too.)
    for p in Notepad Paint; do while wm together "Untitled - $p" kill; do sleep 0.5; done; done
    need "together: its windows closed, the session waits for another program" eval 'settled 8 count_is together 0 && sleep 1 && ! said together "session 1: exited" 0 "$l"' || return
    starts
    need "together: a desktop has it end first" said together "session 3: a desktop: session 1, with no window left, ends first" 10 "$l" || return
    expect "together: it logs off" eval 'said together "session 1: exited \(status 0\)" 12 "$l" && said together "^The remote session was logged off\." 0 "$l"'
    need "together: then the desktop asks for its password" said together "session 3: asks for credentials" 10 "$l" || return
    expect "together: and not before" [ "$(tail -n +"$((l + 1))" "$W/together.log" | grep -anE 'session 1: exited|session 3: asks for credentials' | head -1 | grep -c 'exited')" = 1 ]
    password
    expect "together: the desktop connects" said together "session 3: connected" 20 "$l"
    # (Full screen, it would keep the keyboard from what comes next.)
    is_session 3 "$l" && kill -TERM "${SESSION[together]}"
    expect "together: and ends when told to" said together "session 3: exited \(status 0\)" 8 "$l"
    smoke_term "^$BIN/rustytsc( |$)"; smoke_term "^$BIN/rustytsc-session .*together\.rdp"
    unset 'SESSION[together]'

    # No app running: --wait starts one apart, which outlives it no longer than it has to.
    # (With a server of its own: that one's windows outlive its connections.)
    mkdir "$W/entries"
    for p in notepad paint; do
        printf 'full address:s:%s:%s\r\nusername:s:%s\r\nremoteapplicationmode:i:1\r\nremoteapplicationprogram:s:%s\r\nremoteapplicationname:s:My %s\r\n' \
            "${ADDRESS[alone]}" "$RT_PORT" "$RT_USER" "$p" "$p" > "$W/entries/$p.rdp"
    done
    timeout 30 "$BIN/rustytsc" "--import=$W/entries" > "$W/import.log" 2>&1 < /dev/null
    l=$(lmark together)
    starts_entry paint --wait; w=$!
    said together "asks for credentials" 20 "$l" || { fail "together: --wait without an app: nothing asks"; dump together; return; }
    expect "together: --wait with no app running: the app is a process of its own" eval '[ "$(pgrep -cf "^$BIN/rustytsc --serve")" -ge 1 ] && running $w'
    password
    said together "session 1: connected" 20 "$l"
    is_session 1 "$l"
    need "together: the program shows, and --wait stays" eval 'settled 8 shows together "Untitled - Paint" && running $w' || return
    starts_entry notepad
    expect "together: another entry of the directory opens beside it, over the same connection" eval 'settled 8 shows together "Untitled - Notepad" && count_is together 2 && [ "$(times alone 0 "connection [0-9]+: from ")" = 1 ]'
    if [ -n "${RAIL_PICTURES:-}" ]; then
        "$BIN/rustytsc" --manager < /dev/null >> "$W/together.log" 2>&1; sleep 2
        grim "$W/together-manager.png"
        swaymsg '[title="Connection Manager"] kill' > /dev/null; sleep 1
    fi
    wm together "Untitled - Notepad" kill
    said together "session 1: its program 1 is over" 8 "$l"
    wm together "Untitled - Paint" kill
    expect "together: closed, the session ends, and --wait with it, status 0" eval 'exits $w 15 && [ "$STATUS" = 0 ]'
    expect "together: and the app" settled 5 eval '[ -z "$(smoke_mine "^$BIN/rustytsc --serve")" ]'
    expect "together: no panic" no_panic together
}

# --- A farm: the server redirects the running session -----------------------------------------
farm() {
    local m l id
    session farm /w:1000 /h:700
    heard farm 0 "connection 1: activated" 20 && settled 5 count_is farm 1 || { fail "farm: no session at the first server"; dump farm; return; }
    heard farm 0 "display control: open, capabilities sent" 10
    expect "farm: the first server has the session at its start size (1000x700)" heard farm 0 "post-connect .* desktop=1000x700 " 1
    id=$(windows farm | cut -d' ' -f1)
    # Later than the window's own first sizes.
    sleep 1
    m=$(smark farm)
    swaymsg "[con_id=$id] resize set 900 600, focus" > /dev/null
    expect "farm: resized here, the first server's desktop is 900x600" heard farm "$m" "resized to 900x600" 5
    expect "farm: a key reaches the first server" settled 3 eval 'typed 36; [ "$(presses farm "$m" 36)" -ge 1 ]'
    expect "farm: AltGr+Tab in a desktop is sent whole" altgr_tab farm 2
    m=$(smark farm); l=$(lmark farm)
    # One held as the server redirects, and one typed right after.
    kb +37 s50
    if [ "$BREAK" = drop ]; then tell farm drop drop; else tell farm "redirect ${ADDRESS[farm2]}" "redirection to ${ADDRESS[farm2]} sent"; fi
    kb +38 -38 -37 s10
    expect "farm: the session goes to the second server and signs in there" heard farm2 0 "connection 1: activated" 15
    expect "farm: with the user's name and password (NLA)" heard farm2 0 "logon nla=yes user=\"$RT_USER\" .* password=delegated" 1
    expect "farm: at the size of now, 900x600, from the start" heard farm2 0 "post-connect .* desktop=900x600 " 5
    expect "farm: the first server's connection is over, and no other came to it" \
        eval 'heard farm "$m" "connection 1: ended" 5 && [ "$(times farm 0 "connection [0-9]+: from ")" = 1 ]'
    expect "farm: the same window here" eval 'settled 3 count_is farm 1 && [ "$(windows farm | cut -d" " -f1,4,5)" = "$id 900 600" ]'
    sleep 1
    expect "farm: no key pressed before the redirection reaches the second server (#28)" \
        [ "$(presses farm2 0 36) $(presses farm2 0 37)" = "0 0" ]
    expect "farm: nor one typed while it was under way twice" [ $(( $(presses farm "$m" 38) + $(presses farm2 0 38) )) -le 1 ]
    m=$(smark farm2)
    swaymsg "[con_id=$id] focus" > /dev/null
    typed 50; typed 49
    heard farm2 "$m" "code:0x0031\)" 3
    expect "farm: keys typed there reach it, once each" [ "$(presses farm2 "$m" 50) $(presses farm2 "$m" 49)" = "1 1" ]
    expect "farm: the same process (pid ${PID[farm]})" child "${PID[farm]}"
    at farm2 rt_command logoff "logoff .*close sent"
    expect "farm: the second server logs off: the session ends, status 0" eval 'ended farm 10 && [ "$STATUS" = 0 ]'
    expect "farm: 'The remote session was logged off.'" said farm "^The remote session was logged off\." 1
    expect "farm: no panic" no_panic farm
}

# The same for a program's windows, the screen having changed since the start: the second
# server has the monitors of now from the first word (#27). It is another session: the program
# is started there, and the first one's window goes.
farm_app() {
    local m
    session app --app=notepad --debug=rail
    opens app || return
    m=$(smark app)
    swaymsg output HEADLESS-1 resolution 1400x900 > /dev/null
    expect "farm, a program: the screen changed, the first server gets its monitors anew (1400x900)" heard app "$m" "resized to 1400x900" 10
    heard app "$m" "rail: desktop hooked, 1 window" 5
    m=$(smark app)
    if [ "$BREAK" = drop ]; then tell app drop drop; else tell app "redirect ${ADDRESS[app2]}" "redirection to ${ADDRESS[app2]} sent"; fi
    expect "farm, a program: the session goes to the second server" heard app2 0 "connection 1: activated" 15
    expect "farm, a program: with the monitors of now, 1400x900, not those it started with (#27)" heard app2 0 "post-connect .* desktop=1400x900 " 1
    expect "farm, a program: it is started there, once" eval 'heard app2 0 "rail: exec \"notepad\"" 8 && sleep 0.5 && [ "$(started app2 0)" = 1 ]'
    expect "farm, a program: its window shows, the first server's gone" eval 'settled 5 count_is app 1 && settled 3 whole app "Untitled - Notepad" $BLUE'
    wm app "Untitled - Notepad" kill
    expect "farm, a program: closed, the second server logs off, status 0" eval 'heard app2 0 "exec \"conhost.exe\"" 5 && ended app 5 && [ "$STATUS" = 0 ]'
    expect "farm, a program: no panic" no_panic app
}

# --- A smaller screen at 125 % beside one at 100 % -------------------------------------------
# across Y: both of the window's inner edges on row Y of the 125 % screen fall between two of
# its pixels, none a mixture: 8 remote pixels of border are 10 there, from 50 to 849.
across() {
    grim -o "$OUT2" -t ppm "$W/shot.ppm" || return 1
    near 183060 59 "$1" && near $BLUE 60 "$1" && near $BLUE 839 "$1" && near 183060 840 "$1"
}
# plain Y: on row Y of that screen the stroke drawn by "rail letters" is there (dark in the
# middle, from 200 to 203) and has next to no colour, and the red line at 250 has its own.
plain() {
    local x
    grim -o "$OUT2" -t ppm "$W/shot.ppm" || return 1
    for x in $(seq 197 206); do [ "$(tint $x "$1")" -le 50 ] || return 1; done
    [ "$($PIX "$W/shot.ppm" at 202 "$1" | cut -d' ' -f2)" -lt 90 ] && near E00000 250 "$1"
}
# tint X Y: how far apart the pixel's channels are.
tint() { $PIX "$W/shot.ppm" at "$1" "$2" | tr ' ' '\n' | sort -n | sed -n '1p;$p' | paste -sd' ' | awk '{ print $2 - $1 }'; }
# as_sent Y: there it has the colours sent, each pixel the mean by area of those under it.
as_sent() {
    grim -o "$OUT2" -t ppm "$W/shot.ppm" || return 1
    near FF8000 200 "$1" && near 402000 201 "$1" && near 004080 202 "$1" && near 40A0FF 203 "$1" && near E00000 250 "$1"
}
# enlarged NAME [OPTION...]: a session's window on the screen at 125 %, at 40,40, of a program
# that isn't drawn at that scale.
enlarged() {
    swaymsg focus output HEADLESS-1 > /dev/null
    session "$@" --app=notepad --debug=rail
    said "$1" "rail: window 100 drawn" 20 && settled 5 shows "$1" "Untitled - Notepad" || { fail "$1: the program's window doesn't show"; dump "$1"; return 1; }
    tell "$1" "rail follow 100 off"
    over "$1" "$OUT2"
}
# over NAME OUTPUT: its window on that screen, at 40,40.
over() { wm "$1" "Untitled - Notepad" "move container to output $2"; wm "$1" "Untitled - Notepad" "move position 40 40"; }
# sharp WIDTH HEIGHT: the window at 40,40 of the 125 % screen is WIDTH x HEIGHT of its pixels,
# each the server's: 8 of border at every side, none a mixture.
sharp() {
    grim -o "$OUT2" -t ppm "$W/shot.ppm" || return 1
    near 183060 57 300 && near $BLUE 58 300 && near $BLUE $((50 + $1 - 9)) 300 && near 183060 $((50 + $1 - 8)) 300 \
        && near $BLUE 200 $((50 + $2 - 9)) && near 183060 200 $((50 + $2 - 8))
}
# dialog_shows: the dialog's red is on the 125 % screen.
dialog_shows() {
    local x y w h
    read -r _ x y w h _ < <(window follow Font) && [ -n "$h" ] && grim -o "$OUT2" -t ppm "$W/shot.ppm" \
        && near $RED $(( (x - 1600) * 5 / 4 + 60 )) $(( y * 5 / 4 + 60 ))
}
# dialog_drawn SCALE: drawn at that scale last. dialog_is N: N by N here, about.
dialog_drawn() { grep -a "window 400 drawn at" "$W/follow.log" | tail -1 | grep -q "scale $1\$"; }
dialog_is() { window follow Font | awk -v n="$1" '{ exit !(($4-n)^2 <= 36 && ($5-n)^2 <= 36) }'; }
# about NAME WIDTH HEIGHT: the window's size here, to two pixels (the borders grow by whole ones).
about() { window "$1" "Untitled - Notepad" | awk -v w="$2" -v h="$3" '{ exit !(($4-w)^2 <= 4 && ($5-h)^2 <= 4) }'; }
# steady MARK: no frame since that line of the session's log showed the window at another size
# than its scale's: 877x626 at 125 %, 700x500 at 100 % (each to 2 pixels).
steady() {
    tail -n +$(( $1 + 1 )) "$W/follow.log" | grep -a "window 100 drawn at" | sed -E 's/.*drawn at \(([0-9]+), ([0-9]+)\).*scale ([0-9.]+).*/\1 \2 \3/' \
        | awk '{ n++; w = $3 == 1.25 ? 877 : 700; h = $3 == 1.25 ? 626 : 500; if (($1-w)^2 > 4 || ($2-h)^2 > 4) { print "a frame at " $0; bad = 1 } } END { exit bad || !n }'
}
p2() { timeout 9 "$W/vp" "$SWAY_W" "$SWAY_H" "$@"; }
# never_taller MARK: the dialog was drawn since, and no taller than its 300 pixels at 125 %.
never_taller() {
    tail -n +$(( $1 + 1 )) "$W/follow.log" | grep -a "window 400 drawn at" | sed -E 's/.*drawn at \([0-9]+, ([0-9]+)\).*/\1/' \
        | awk '{ n++; if ($1 > 312) { print "a frame " $1 " high"; bad = 1 } } END { exit bad || !n }'
}
# A program that Windows draws at each monitor's scale.
followed() {
    local m l moves='rail: window 100 from [0-9]+ to [0-9]+ %'
    swaymsg focus output HEADLESS-1 > /dev/null
    session follow --app=notepad --debug=rail
    said follow "rail: window 100 drawn" 20 && settled 5 shows follow "Untitled - Notepad" || { fail "scale: the program's window doesn't show"; dump follow; return 1; }
    tell follow "rail frame 100 7"
    wm follow "Untitled - Notepad" "resize set 700 500"
    expect "scale: its invisible borders are learnt (7 at 100 %)" state_is follow "100=0,0 700x500 "
    m=$(smark follow); l=$(lmark follow)
    over follow "$OUT2"
    expect "scale: taken to the screen at 125 %, the window is sized anew there, once" eval 'heard follow "$m" "from 100 to 125 %: 877x626" 5 && sleep 1 && [ "$(times follow "$m" "$moves")" = 1 ]'
    expect "scale: at its place with the borders of that scale (8), its size kept" state_is follow "100=1600,0 877x626 "
    expect "scale: as large on the screen as before" about follow 700 500
    expect "scale: drawn at that screen's pixels, one for one" settled 3 sharp 877 626
    expect "scale: no frame between showed another size" steady "$l"
    m=$(smark follow); l=$(lmark follow)
    over follow HEADLESS-1
    expect "scale: back on the first screen, it is as it was" eval 'heard follow "$m" "from 125 to 100 %" 5 && state_is follow "100=0,0 700x500 "'
    expect "scale: as large on the screen, its picture whole" eval 'about follow 700 500 && SHOT_OUT=HEADLESS-1 settled 3 whole follow "Untitled - Notepad" $BLUE'
    expect "scale: nor did a frame on the way back" steady "$l"
    # Dragged by its title bar: Windows says that its own move loop is over only later.
    m=$(smark follow); l=$(lmark follow)
    tell follow "rail loop 100 9 300,10"
    over follow "$OUT2"
    expect "scale, dragged: over there, and still held here, Windows' move loop is told to end" said follow "window 100 is over on another scale" 1
    timeout 5 "$W/vp" "$SWAY_W" "$SWAY_H" @1750,150 s50 @1755,155 s50
    sleep 0.4
    expect "scale, dragged: nothing is sent while Windows' move loop runs" [ "$(times follow "$m" "rail: move 100 ")" = 0 ]
    tell follow "rail loop 100 end 300,10"
    expect "scale, dragged: the window goes there once that is over, sized anew once" eval 'heard follow "$m" "from 100 to 125 %" 3 && sleep 1 && [ "$(times follow "$m" "$moves")" = 1 ] && [ "$(times follow "$m" "in its loop")" = 0 ]'
    expect "scale, dragged: as large on the screen as before, one pixel for one" eval 'about follow 700 500 && settled 3 sharp 877 626'
    expect "scale, dragged: no frame between showed another size" steady "$l"
    # A size given there, and a menu.
    wm follow "Untitled - Notepad" "resize set 600 400"; wm follow "Untitled - Notepad" "move position 40 40"
    expect "scale: a size given there goes to the server in that screen's pixels" state_is follow "100=1600,0 750x500 "
    expect "scale: and shows so" settled 3 sharp 750 500
    tell follow "rail window 200 1650,50 200x100 $GREEN popup owner=100"
    expect "scale: a menu there is at its place, at the same scale" settled 3 eval 'grim -o "$OUT2" -t ppm "$W/shot.ppm" && near $GREEN 110 110 && near $GREEN 290 190 && near $BLUE 97 130 && near $BLUE 303 130'
    tell follow "rail delete 200"
    # Dialogs as Word's: their contents follow the scale, their size doesn't, and each move at
    # 125 % but the first makes them taller by that.
    tell follow "rail follow 100 dialogs"
    m=$(smark follow)
    tell follow "rail window 400 1700,100 300x300 $RED bare owner=100 Font"
    expect "scale: a dialog opens there at once, not black first" eval "sleep 0.5; dialog_shows"
    expect "scale: where Windows had it, not moved" eval 'sleep 0.7; [ "$(times follow "$m" "rail: move 400 ")" = 0 ] && state_is follow "400=1700,100 300x300 "'
    wm follow "Font" "move container to output HEADLESS-1"
    expect "scale: taken to the screen at 100 %, it has its size there, soon" eval 'heard follow "$m" "rail: move 400 " 2 && sleep 0.4 && state_is follow "400=-?[0-9],0 2(3[2-9]|4[0-8])x2(3[2-9]|4[0-8]) " 1'
    expect "scale: and shows at that scale, as large as before" eval 'dialog_drawn 1 && dialog_is 240'
    m=$(smark follow)
    wm follow "Font" "move container to output $OUT2"
    expect "scale: and back again, no taller, soon" eval 'heard follow "$m" "rail: move 400 " 2 && sleep 0.4 && state_is follow "400=1[56][0-9][0-9],0 (29[2-9]|30[0-8])x(29[2-9]|30[0-8]) " 1'
    expect "scale: as large on the screen as before" eval 'dialog_drawn 1.25 && dialog_is 240'
    expect "scale: in two moves at most" eval 'sleep 1.2; [ "$(times follow "$m" "rail: move 400 ")" -le 2 ]'
    # Word makes it taller there each time it gets or loses the focus, too.
    # to_focus TITLE ID: focused here, it is the server's active window, the dialog at its size.
    to_focus() { wm follow "$1" focus; state_is follow "$2=[^;]* active" 5 && state_is follow "400=1[56][0-9][0-9],0 (29[2-9]|30[0-8])x" 5; }
    to_focus Font 400
    m=$(smark follow); l=$(lmark follow)
    for _ in 1 2 3; do to_focus "Untitled - Notepad" 100; to_focus Font 400; done
    expect "scale: in and out of the focus, it is no taller, though the server makes it so each time" \
        eval '[ "$(times follow "$m" "window 400 grew with the focus")" -ge 5 ] && state_is follow "400=1[56][0-9][0-9],0 (29[2-9]|30[0-8])x(29[2-9]|30[0-8]) " && dialog_is 240'
    expect "scale: nor did a frame show it taller" never_taller "$l"
    # Out of the way of a click on its window, it keeps its size as well: as long as moves make
    # it taller, and once they don't any more.
    wm follow Font "move position 700 350"
    for on in "" on; do
        [ -z "$on" ] || tell follow "rail follow 400 on"
        m=$(smark follow)
        p2 @2300,600 s300 @1720,140 s300 c272 s300
        expect "scale: out of the way of a click there, it keeps its size${on:+, stretched no more}" \
            eval '[ "$(times follow "$m" "rail: move 400 ")" -ge 1 ] && ! state_now follow "400=1[56][0-9][0-9],0 " && state_is follow "400=[0-9]+,[0-9]+ (29[2-9]|30[0-8])x(29[2-9]|30[0-8]) " && dialog_is 240'
        # Back at the corner for the next one: its window's size leaves no other place.
        [ -n "$on" ] || { wm follow Font "move container to output HEADLESS-1"; state_is follow "400=-?[0-9],0 2(3[2-9]|4[0-8])x2(3[2-9]|4[0-8]) " 5
            wm follow Font "move container to output $OUT2"; state_is follow "400=1[56][0-9][0-9],0 (29[2-9]|30[0-8])x(29[2-9]|30[0-8]) " 5; wm follow Font "move position 700 350"; }
    done
    tell follow "rail delete 400"
    settled 3 gone follow Font
    # One that Windows opened partly off the monitor has to be moved.
    tell follow "rail window 401 1700,-40 300x300 $RED bare owner=100 Font"
    expect "scale: a dialog off the screen's top is moved onto it, no taller" eval 'sleep 1.2; state_is follow "401=1[56][0-9][0-9],0 (29[2-9]|30[0-8])x(29[2-9]|30[0-8]) "'
    expect "scale: and shows so" eval 'dialog_shows && dialog_is 240'
    tell follow "rail delete 401"
    settled 3 gone follow Font
    # The screen's scale changes under a window maximized there (sway leaves it at the 600x400
    # it has here) to five thirds, which Windows is told as 167 %.
    tell follow "rail show 100 maximized"
    expect "scale: maximized on the server, a window keeps the size it is given here" eval 'state_is follow "100=1600,0 1200x800 maximized" 5 && about follow 600 400'
    m=$(smark follow); l=$(lmark follow)
    swaymsg output "$OUT2" scale 1.6666666 > /dev/null
    expect "scale changed to 167 %: the server hears of it" heard follow "$m" "layout 2 monitor" 8
    expect "scale changed: the window has the size it is given in the screen's pixels of now" said follow "window 100 drawn at .1000, 667.*scale 1.6666" 5 "$l"
    swaymsg output "$OUT2" scale 1.25 > /dev/null
    expect "scale changed back: as it was" eval 'said follow "window 100 drawn at .750, 500.*scale 1.25" 5 "$(( $(grep -an "scale 1.6666" "$W/follow.log" | tail -1 | cut -d: -f1) ))"'
    expect "scale: no panic" no_panic follow
    kill "${PID[follow]}"; ended follow 6
}
scaled() {
    OUT2=
    smoke_outputs MAIN:1600x1000@0,0 OUT2:1200x800@1600,0*1.25 || { fail "scale: no second screen"; return 1; }
    # The keyboard that typed last may be gone (the passwords'), and sway then names none with the
    # focus, which goes unheard so: Shift, on the one that stays.
    typed 42
    followed
    enlarged scale || return
    expect "scale: the server is told each screen's scale" \
        eval 'heard scale 0 "rail: monitor 0,0 1600x1000 scale 100" 2 && heard scale 0 "rail: monitor 1600,0 1200x800 scale 125" 2'
    expect "scale: a program that isn't sized anew keeps its size" eval 'heard scale 0 "rail: move 100 1600,0," 3 && sleep 1.2 && about scale 640 400 && state_is scale "100=1600,0 640x400 "'
    expect "scale: on the screen at 125 % the window is drawn at its pixels, its edges sharp" settled 5 across 300
    tell scale "rail letters 100"
    expect "scale: a stroke keeps the colours it was sent with, the filter being crisp and nothing sharpened" settled 3 as_sent 200
    expect "scale: no panic" no_panic scale
    kill "${PID[scale]}"; ended scale 6
    # The same with the other filter, as a connection file asks for it.
    enlarged smooth --set "rustytsc enlarge filter:s:smooth" --set "rustytsc sharpen:i:18" || return
    expect "scale, smooth: the window's edges are sharp there too" settled 5 across 300
    tell smooth "rail letters 100"
    expect "scale, smooth: a stroke's ClearType fringes don't show, and a red line stays red" settled 3 plain 200
    expect "scale, smooth: no panic" no_panic smooth
    kill "${PID[smooth]}"; ended smooth 6
    # A filter there was until 1.8.6: a connection saved with it opens, with the default one.
    enlarged gone --set "rustytsc enlarge filter:s:ravu" || return
    tell gone "rail letters 100"
    expect "scale: a connection saved with the RAVU filter opens, and is enlarged with the crisp one" settled 3 as_sent 200
    expect "scale, a filter that is gone: no panic" no_panic gone
    kill "${PID[gone]}"; ended gone 6
    # The outline and the account's name are drawn over the server's border, or aren't.
    swaymsg focus output HEADLESS-1 > /dev/null
    session marked --app=notepad --debug=rail
    opens marked && expect "plain windows: not asked for, a window has its outline and the account's name" settled 3 marked marked
    kill "${PID[marked]}"; ended marked 6
    session plain --app=notepad --debug=rail --plain-windows
    opens plain && expect "plain windows: the picture is the server's to its very edges, with no name over it" settled 5 unmarked plain
    expect "plain windows: no panic" no_panic plain
}

# marked NAME, unmarked NAME: this client's outline is on the window's edges and the account's
# name at its top, or neither is: the edges and the inside have the server's colours.
edges() {
    local id x y w h i on=0 off=0
    read -r id x y w h _ <<< "$(window "$1" "Untitled - Notepad")"
    [ -n "${h:-}" ] && grim -o HEADLESS-1 -t ppm "$W/shot.ppm" || return 1
    for i in "$x $((y + h / 2))" "$((x + w - 1)) $((y + h / 2))" "$((x + 40)) $y" "$((x + 40)) $((y + h - 1))"; do
        near 183060 $i && off=$((off + 1)); near 3866B3 $i && on=$((on + 1))
    done
    NAMED=
    $PIX "$W/shot.ppm" far $((x + 20)) $((y + 10)) $((x + w - 20)) $((y + 24)) 48 96 192 30 100 > /dev/null && NAMED=1
    EDGES="$on $off"
}
marked() { edges "$1" && [ "$EDGES" = "4 0" ] && [ -n "$NAMED" ]; }
unmarked() { edges "$1" && [ "$EDGES" = "0 4" ] && [ -z "$NAMED" ]; }

# --- The run -----------------------------------------------------------------------------------
GPU=1
if want K16 || want main || want restart || want takeover || want shared || want together || want scale; then
    "$BIN/rustytsc-session" --capabilities < /dev/null > "$W/capabilities.txt" 2>&1
    if ! grep -aq "^capability gpu: yes" "$W/capabilities.txt"; then
        GPU=
        why="RemoteApp: no EGL here ($(grep -a 'capability gpu' "$W/capabilities.txt" || echo "no 'capability gpu' line"))"
        if [ -n "${SMOKE_REQUIRE_GPU:-}" ]; then fail "$why, where SMOKE_REQUIRE_GPU requires it"; else skip "$why"; fi
    fi
fi
T0=$SECONDS
PARTS=()
if [ -n "$GPU" ]; then
    want K16 && { serve none --gfx --rail; part k16 & PARTS+=("k16 $!"); }
    if want main; then
        serve main --gfx --rail
        main_windows && MAIN=1
    fi
    if want restart; then serve restart --gfx --rail; serve closed --gfx --rail; serve closed2 --gfx --rail; serve refused --gfx --rail --reconnect-tokens; fi
    if want restart; then serve restore --gfx --rail; serve off --gfx --rail; fi
fi
if want farm; then serve farm; serve farm2; fi
echo "--- side by side from here ($(( SECONDS - T0 )) s)"
# They have no use for the focus but the farm, which asks for it: no window opened takes it.
swaymsg 'no_focus [title="Notepad"]' > /dev/null
if [ -n "$GPU" ] && want restart; then
    for p in restart restore closed_same closed_other refused; do part $p & PARTS+=("$p $!"); done
fi
if [ -n "$GPU" ] && want shared; then serve shared --gfx --rail; serve asks --gfx --rail; part shared & PARTS+=("shared $!"); fi
if [ -n "$GPU" ] && want takeover; then serve taken --gfx --rail --single-session; part takeover & PARTS+=("takeover $!"); fi
want farm && { part farm & PARTS+=("farm $!"); }
[ -n "${MAIN:-}" ] && main_end
for p in ${PARTS[@]+"${PARTS[@]}"}; do
    wait "${p#* }"
    echo "--- ${p% *}"
    cat "$W/${p% *}.out"
    # A part that checked nothing failed too.
    grep -q "^PASS: " "$W/${p% *}.out" && ! grep -q "^FAIL: " "$W/${p% *}.out" || FAILED=1
done
# Alone, for the keyboard: another layout for a moment.
if [ -n "$GPU" ] && want main; then serve local --gfx --rail; echo "--- local_tab"; local_tab; fi
# Alone, for the keyboard: the app's questions are answered by it.
if [ -n "$GPU" ] && want together; then serve together --gfx --rail; serve alone --gfx --rail; echo "--- together"; together; fi
# Alone, at the end: it changes the screen.
if [ -n "$GPU" ] && want farm; then serve app --gfx --rail; serve app2 --gfx --rail; echo "--- farm_app"; farm_app; fi
if [ -n "$GPU" ] && want scale; then serve scale --gfx --rail; serve smooth --gfx --rail; serve gone --gfx --rail; serve marked --gfx --rail; serve plain --gfx --rail; serve follow --gfx --rail; echo "--- scale"; scaled; fi
echo "--- $(( SECONDS - T0 )) s"
if [ $FAILED = 0 ]; then echo "PASS (the logs: $W)"; else echo "FAIL (the logs: $W)"; fi
if [ "$KEEP" = --keep ]; then
    trap - INT TERM HUP EXIT
    kill "$WATCHDOG" 2> /dev/null
    echo "kept: the servers ($W/*/rt-control), sway (WAYLAND_DISPLAY=$WAYLAND_DISPLAY)"
fi
exit $FAILED
