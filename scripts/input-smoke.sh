#!/usr/bin/env bash
# Smoke test for the session's input, without a remote computer: rustytsc-session
# against FreeRDP's Sample server on this machine (tests/smoke/sample-server.sh), in a
# headless sway, driven through a virtual keyboard and pointer (tests/smoke/vk.c, vp.c)
# and checked from what reached the server: its debug log, read as events by
# tests/smoke/serverlog.py. Also the session's log, sway's tree, pictures of the output
# (tests/smoke/pix.py) and the sound server's recording streams. These are the live cases
# (tests/live/cases.toml) it stands in for:
#   E3   left, right, middle, back and forward buttons, a chord, the wheel both ways,
#        touchpad scrolling;
#   E5   the Windows key alone stays local in a window, and goes in full screen;
#   E6   Ctrl+Alt+M holds the pointer: while the server shows its own, ours shows, moves
#        as ever and can't leave the window; while it hides it, ours is locked: motion goes
#        as deltas, fractions carry over, clicks keep the remote cursor put; Ctrl+Alt+M
#        releases it (E6 and E6T: our own server, tests/smoke/rt-server.sh, which hides
#        and shows its pointer when told);
#   E6T  the same in the app (the view a tab has too, here in a window of its own), which
#        holds the pointer for the session: also not without the pointer on the picture,
#        and let go when the window loses the keyboard;
#   E1   every kind of key reaches the server as its scancode (extended keys, Pause,
#        Ctrl+Break, Shift); keys held when focus leaves are released there, nothing
#        repeats or is pressed again on return, nothing sticks; with local text, a
#        character as Unicode while Ctrl+A, Enter and Space stay scancodes, and AltGr not sent;
#   E1T  local text in the app (the view a tab has too): the same characters, and the right
#        Alt an Alt or AltGr as the layout has it;
#   E2   lock keys set or cleared while another window has focus reach the server on
#        return; a change while focused goes at once;
#   R5   the locks survive an auto-reconnect and a server's reactivation (the session
#        used to turn Num and Caps Lock off on the server after either); each focus-in
#        checked on its own: the reconnect's before the g that reactivates, which waits
#        for it;
#   G6   the microphone, partly: allowed for an untrusted file, its backend loads, and
#        nothing records until a server asks (the Sample never opens its AUDIO_INPUT
#        channel: the device opening, sound flowing, the source and closing with the
#        channel wait for a server of our own). The streams are checked only with the
#        run's own virtual microphone (headless-env's PipeWire), never a desktop's;
#   B5   the full-screen connection bar: hides 1.5 s on, shows "user @ host", Pin holds
#        it, Statistics, back with the window, drags sideways and stays there, Restore;
#        none of the bar's clicks or its drag reach the server, whose log shows B5's own
#        moves over the desktop (else that "none" would prove nothing); a drag from the
#        desktop across the bar is the server's, whole.
# Not covered here (Windows judges them): the characters a layout, AltGr or dead keys
# make, what Explorer does with back and forward, a microphone's level, Scroll Lock (the
# session syncs Num and Caps only), and Minimize itself (sway ignores it). Nor, in B5 run
# alone, that the server logs clicks (only moves are its control there; E3 shows clicks).
# Never type g, x, r, i, c or s into a session (the Sample acts on them) but where a case
# means to: R5's g (a reactivation).
#
# Usage: scripts/input-smoke.sh [--keep]
#   CASES="E3 E1" runs only those. It runs itself inside tests/smoke/headless-env.sh (G6
#   needs its PipeWire and virtual microphone: its checks are skipped without them, or
#   fail where SMOKE_REQUIRE_PIPEWIRE is set, as in CI). Build first: scripts/cargo.sh build -p
#   rustytsc-session -p rustytsc (E6T's). Logs and pictures in /tmp/rt-input (SMOKE_DIR). Interrupted, hung
#   up, past 6 minutes or ended early by an error, it stops the sessions, the server and
#   sway (--keep leaves them running only when it ends normally).
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-input}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
SAMPLE_PORT=${SAMPLE_PORT:-33905}
source "$ROOT/tests/smoke/sample-server.sh"
RT_PORT=${RT_PORT:-33912}
source "$ROOT/tests/smoke/rt-server.sh"
source "$ROOT/tests/smoke/input.sh"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
skip() { echo "SKIP: $*"; }
# required WHAT WHY: a SKIP, or that FAIL where SMOKE_REQUIRE_PIPEWIRE says the machine
# has the run's own PipeWire (CI).
required() {
    if [ -n "${SMOKE_REQUIRE_PIPEWIRE:-}" ]; then fail "$1: $2, where SMOKE_REQUIRE_PIPEWIRE requires it"; else skip "$1: $2"; fi
}
# check WHAT COMMAND...: pass or fail on the command's status, with its output.
check() {
    local what=$1 out
    shift
    if out=$("$@" 2>&1); then pass "$what${out:+ ($out)}"; else fail "$what${out:+ ($out)}"; fi
}
run() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }

[ -x "$BIN/rustytsc-session" ] || { echo "$BIN/rustytsc-session is missing: scripts/cargo.sh build -p rustytsc-session"; exit 2; }
for tool in grim swaymsg python3 openssl; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

# Only this run's sessions, keyboard and pointers (see smoke_kill), the server and sway.
# Once: a signal's trap runs it, then the exit's.
stop() {
    # Once, and whole: a signal (a second Ctrl+C, the watchdog) can't cut it short, and
    # the watchdog goes first, so it can't report a stop that a normal end is making.
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "^$BIN/rustytsc "
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "^$BIN/rustytsc-session "
    smoke_kill TERM "^(timeout [0-9]+ )?$W/v[kp] "
    smoke_kill TERM "^sleep 151$"
    kb_stop; drop_pointer
    smoke_stop_server
    rt_stop_server
    smoke_stop_sway
}
# Interrupted, hung up, timed out (the watchdog's TERM) or ended any other way, even by an
# error that takes the script down early: nothing of the run is left behind.
trap 'echo "interrupted: stopping the sessions, the server and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
smoke_build_helpers || exit 2
smoke_build_server || exit 2
{ run E6 || run E6T || run E1T; } && { rt_build_server || exit 2; }
# sway 1.9 locks a pointer only for a seat with a config (sway_cursor_constrain): E6.
smoke_start_sway <<< "seat * pointer_constraint enable" || { stop; exit 2; }
export WLOG_FILTER=$SAMPLE_WLOG
smoke_start_server || { stop; exit 2; }
unset WLOG_FILTER
kb_start || { echo "vk didn't start"; stop; exit 2; }
keep_pointer
smoke_watchdog 360
PIX="python3 $ROOT/tests/smoke/pix.py"
GREY="160 160 160"
BAR="33 38 48"

# The session's windows, one a line: "NAME|FULLSCREEN|X Y W H|PID|focused" (the content's
# place on the output, whatever sway's border; "focused" or nothing).
cat > "$W/wins.py" <<'PY'
import json, sys
def walk(n):
    if n.get("app_id") == sys.argv[1]:
        r, w = n["rect"], n["window_rect"]
        print("%s|%s|%d %d %d %d|%s|%s" % (n.get("name"), n.get("fullscreen_mode", 0), r["x"] + w["x"], r["y"] + w["y"], w["width"], w["height"], n.get("pid"),
              "focused" if n.get("focused") else ""))
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))
PY
wins() { swaymsg -t get_tree | python3 "$W/wins.py" "$APP_ID"; }
# wait_win PREDICATE SECS: until the one session window's line matches (grep -E).
wait_win() {
    local i
    for i in $(seq $(( $2 * 5 ))); do
        [ "$(wins | wc -l)" = 1 ] && wins | grep -qE "$1" && return 0
        sleep 0.2
    done
    return 1
}
hover() { timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" "$1" "$2" 272 0; }
# pointer STEP...: vp's steps on the output.
pointer() { timeout 60 "$W/vp" "$SWAY_W" "$SWAY_H" "$@"; }
# focus_session: the session's window gets the keyboard, if it hasn't it. Its focus-in
# reaches the server meanwhile (a sync): before a case's mark. (Focusing it again when it
# has the focus sends it enter again, the pointer's leave too.)
focus_session() {
    wins | grep -q '|focused$' && return 0
    swaymsg "[app_id=\"$APP_ID\"] focus" > /dev/null
    sleep 0.5
}
# keys MASK CODE: a key with modifiers held (on the run's keyboard, see kb).
keys() { kb m0 s100 "m$1" "+$2" "-$2" m0 s300; }
picture() { grim -t ppm -o HEADLESS-1 "$W/$1.ppm"; }
# Since a mark: the lines of a log after it.
mark() { wc -l < "$1"; }
since() { tail -n +"$(( $2 + 1 ))" "$1"; }
has() { grep -aqF -- "$1" "$LOG"; }
# wait_log TEXT SECS [MARK]: the session's log has that text (fixed), after line MARK.
wait_log() {
    local i
    for i in $(seq $(( $2 * 5 ))); do since "$LOG" "${3:-0}" | grep -aqF -- "$1" && return 0; sleep 0.2; done
    return 1
}
# wait_server TEXT SECS [MARK]: the same in the server's log.
wait_server() {
    local i
    for i in $(seq $(( $2 * 5 ))); do since "$W/server.log" "${3:-0}" | grep -aqF -- "$1" && return 0; sleep 0.2; done
    return 1
}

# start_session NAME FILE ARGS...: a session on the server, signed in, its window there.
# Sets SPID (its timeout's) and LOG. No terminal, so a question nobody expected fails it
# at once. TESTFD=1: as the live test runner starts it (--test-fd, its panel's pipes, left
# quiet), which --test-drop needs.
start_session() {
    local name=$1 file=$2
    shift 2
    LOG=$W/$name.log
    SERVER_MARK=$(server_mark)
    # Not the keyboard's pipes: they'd keep it from seeing its end.
    if [ -n "${TESTFD:-}" ]; then
        setsid timeout 150 "$BIN/rustytsc-session" "$file" ${TRUST---trust-file} --cert-fingerprint="$SAMPLE_FP" --credentials-fd=9 --test-fd=4,5 "$@" \
            9< <(printf '%s\n%s\n' "$SAMPLE_USER" "$SAMPLE_PASSWORD") 4< <(exec sleep 151) 5> >(exec cat > /dev/null) \
            {KB_IN}>&- {KB_OUT}<&- < /dev/null > "$LOG" 2>&1 &
    else
        setsid timeout 150 "$BIN/rustytsc-session" "$file" ${TRUST---trust-file} --cert-fingerprint="$SAMPLE_FP" --credentials-fd=9 "$@" \
            9< <(printf '%s\n%s\n' "$SAMPLE_USER" "$SAMPLE_PASSWORD") {KB_IN}>&- {KB_OUT}<&- < /dev/null > "$LOG" 2>&1 &
    fi
    SPID=$!
    if ! smoke_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 40 || ! grep -aq "signed in to the remote computer" "$LOG"; then
        fail "$name: no sign-in"
        tail -5 "$LOG"
        return 1
    fi
    wait_win . 10 || { fail "$name: no window"; return 1; }
}
# end_session [EXPECTED_STATUS]: close the window as its close button does; the session
# disconnects and ends with that status (0).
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
# same WHAT FILE: the server's events (in $W/got) are FILE's lines, else a diff.
same() {
    if diff -u "$2" "$W/got" > "$W/diff"; then pass "$1"; else fail "$1:"; sed -n '3,40p' "$W/diff"; fi
}
# nothing_held WHAT MARK: no key or button left down on the server since MARK.
nothing_held() {
    local d
    d=$(sheld "$2") && pass "$1" || fail "$1 (still down: $(echo "$d" | tr '\n' ';'))"
}

# --- The "input" session: windowed 1600x900 at 0,100, the desktop 1:1 ------------------
# E3, E1 and E2 share it, each from its own mark in the server's log. The pointer at
# output (x, y) is window-local (x, y - 100): the remote's (x, y - 100).
input_session() {
    smoke_rdp "$W/input.rdp" "screen mode id:i:1" "dynamic resolution:i:0" "smart sizing:i:0"
    start_session input "$W/input.rdp" /w:1600 /h:900 --debug=window || return 1
    swaymsg "[app_id=\"$APP_ID\"] floating enable, resize set 1600 900, move position 0 100" > /dev/null
    wait_win '\|0 100 1600 900\|' 5 || { fail "input: the window didn't take 1600x900 at 0,100 ($(wins))"; return 1; }
    sleep 0.5
}

# E3: each button pressed and released where the pointer is, in window coordinates; X
# buttons as extended mouse events; a chord; one wheel notch each way, both wheels; 7.5
# and 15 px of touchpad scrolling (15 px make a notch).
case_E3() {
    local m
    m=$(server_mark)
    pointer @800,600 s300 c272 s150 c273 s150 c274 s150 c275 s150 c276 s150 \
        d272 s100 d273 s100 u273 s100 u272 s150 v1 s150 v-1 s150 h1 s150 h-1 s150 V7.5 s150 H-15 s300
    cat > "$W/e3.want" <<'EOF'
mouse 9000 800 500
mouse 1000 800 500
mouse A000 800 500
mouse 2000 800 500
mouse C000 800 500
mouse 4000 800 500
ext 8001 800 500
ext 0001 800 500
ext 8002 800 500
ext 0002 800 500
mouse 9000 800 500
mouse A000 800 500
mouse 2000 800 500
mouse 1000 800 500
mouse 0388 0 0
mouse 0278 0 0
mouse 0478 0 0
mouse 0588 0 0
mouse 03C4 0 0
mouse 0588 0 0
EOF
    settled 5 events_are "$W/e3.want" "$m" mouse ext
    same "E3: every button, the chord and the wheels reach the server, at the pointer's place in the window" "$W/e3.want"
    sevents "$m" mouse --moves | grep -q "^mouse 0800 800 500$" && pass "E3: the pointer is at window-local 800,500 (not the output's 800,600)" \
        || fail "E3: no move to 800,500 ($(sevents "$m" mouse --moves | grep 0800 | head -3 | tr '\n' ';'))"
    nothing_held "E3: no button left down" "$m"
}

# mouse_server: rt-server for a case (E6, E6T): sevents and the like read its log.
mouse_server() {
    [ -n "${RT_PID:-}" ] || rt_start_server --log-keys || { fail "$1: no rt-server"; return 1; }
    SERVER_LOG=$W/rt-server.log
}
# watch_mouse CASE: CONN, the connection just made, whose mouse events go in the log.
watch_mouse() {
    CONN=$(grep -aoE '^rt-server: connection [0-9]+: from ' "$SERVER_LOG" | tail -1 | grep -oE '[0-9]+')
    remote_pointer watch "$1"
}
# remote_pointer COMMAND CASE: "cursor COMMAND" for the connection.
remote_pointer() { rt_command "@$CONN cursor $1" "^rt-server: connection $CONN: cursor $1 (sent|on)" > /dev/null || { fail "$2: no answer to 'cursor $1'"; return 1; }; }
# drawn PICTURE X Y: a pointer is drawn at that place of the grey desktop.
drawn() { $PIX "$W/$1.ppm" far $(( $2 - 1 )) $(( $3 + 1 )) $(( $2 + 9 )) $(( $3 + 15 )) $GREY 30 10 > /dev/null; }

# desktop_width: the connection's desktop now.
desktop_width() { grep -aoE "^rt-server: connection $CONN: (post-connect .* desktop=|resized to )[0-9]+x" "$SERVER_LOG" | tail -1 | grep -oE '[0-9]+x$' | tr -d x; }
# pushed_over WHAT: the pointer pushed far over the picture's right edge stops on its last
# pixel, and comes back from there (sway's tree has no pointer: the places the server gets
# tell).
pushed_over() {
    local m at back last=$(( $(desktop_width) - 1 ))
    last_x() { sevents "$m" mouse --moves | grep "^mouse 0800 " | tail -1 | cut -d' ' -f3; }
    m=$(server_mark)
    pointer '>4000,0' s300
    at=$(last_x)
    pointer '>-10,0' s300
    back=$(last_x)
    [ "$at" = "$last" ] && [ "$back" = $(( last - 10 )) ] && pass "$1: pushed 4000 to the right it is on the last pixel, $at, and 10 back at $back" \
        || fail "$1: pushed over the edge (the last pixel is $last): at '$at', then '$back'"
}

# held_checks CASE X Y PRESS: with the pointer at X, Y (output pixels) over the
# picture, and PRESS pressing Ctrl+Alt+M: the pointer held
# while the server shows its own, locked while it hides it, and let go. The local cursor
# in pictures (grim -c).
held_checks() {
    local c=$1 x=$2 y=$3 press=$4 m l f=${1,,}
    grim -c -t ppm -o HEADLESS-1 "$W/$f-free.ppm"
    l=$(mark "$LOG")
    $press
    wait_log "kept in the window while the remote pointer shows" 3 "$l" && since "$LOG" "$l" | grep -aqF "relative mouse on" \
        && pass "$c: Ctrl+Alt+M holds the pointer in the window while the remote one shows" \
        || { fail "$c: Ctrl+Alt+M: $(since "$LOG" "$l" | grep -a "relative mouse" | tr '\n' ';')"; return 1; }
    sleep 0.3
    grim -c -t ppm -o HEADLESS-1 "$W/$f-held.ppm"
    m=$(server_mark)
    pointer '>30,0' s100 c272 s300
    pressed() { sevents "$m" mouse | grep -q "^mouse 1000 "; }
    settled 3 pressed && ! sevents "$m" rel --moves | grep -q . && pass "$c: held, motion and clicks go with their place ($(sevents "$m" mouse | tr '\n' ';'))" \
        || fail "$c: held: $(sevents "$m" mouse rel --moves | tail -5 | tr '\n' ';')"
    pushed_over "$c: held, it can't leave"
    pointer @$x,$y s300
    l=$(mark "$LOG")
    remote_pointer hide "$c"
    wait_log "locked, its motion goes as deltas" 3 "$l" && pass "$c: the server hides its pointer: ours is locked" \
        || { fail "$c: hidden: $(since "$LOG" "$l" | grep -a "relative mouse" | tr '\n' ';')"; return 1; }
    sleep 0.3
    grim -c -t ppm -o HEADLESS-1 "$W/$f-locked.ppm"
    m=$(server_mark)
    pointer '>30,0' s100 '>0,20' s100 '>2.5,0' s100 '>2.5,0' s100 c272 s300
    printf '%s\n' "rel 0800 30 0" "rel 0800 0 20" "rel 0800 2 0" "rel 0800 3 0" "rel 9000 0 0" "rel 1000 0 0" > "$W/$f.want"
    settled 5 events_are "$W/$f.want" "$m" mouse rel
    same "$c: locked, motion goes as deltas (2.5 + 2.5 as 2 then 3) and the click as a relative button, nothing absolute" "$W/$f.want"
    sevents "$m" mouse --moves | grep -q . && fail "$c: absolute moves while locked: $(sevents "$m" mouse --moves | head -3 | tr '\n' ';')" \
        || pass "$c: no absolute move while locked (the remote cursor stays put)"
    l=$(mark "$LOG")
    remote_pointer default "$c"
    wait_log "kept in the window while the remote pointer shows" 3 "$l" && pass "$c: the server shows its pointer again: ours is only held" \
        || fail "$c: shown again: $(since "$LOG" "$l" | grep -a "relative mouse" | tr '\n' ';')"
    sleep 0.3
    grim -c -t ppm -o HEADLESS-1 "$W/$f-shown.ppm"
    m=$(server_mark)
    pointer '>5,0' s300
    placed() { sevents "$m" mouse --moves | grep -q "^mouse 0800 "; }
    settled 3 placed && ! sevents "$m" rel --moves | grep -q . && pass "$c: shown again, motion goes with its place" \
        || fail "$c: shown again: $(sevents "$m" mouse rel --moves | tail -5 | tr '\n' ';')"
    l=$(mark "$LOG")
    $press
    wait_log "relative mouse off" 3 "$l" && pass "$c: Ctrl+Alt+M again releases the pointer" || fail "$c: no 'relative mouse off'"
    # Without a cursor theme there is none to see.
    if drawn "$f-free" "$x" "$y"; then
        drawn "$f-held" "$x" "$y" && pass "$c: the local cursor shows while the remote one does" || fail "$c: held, no local cursor"
        drawn "$f-locked" "$x" "$y" && fail "$c: the local cursor shows while locked" || pass "$c: the local cursor hides while locked"
        drawn "$f-shown" "$x" "$y" && pass "$c: the local cursor is back, where it was" || fail "$c: no local cursor after the lock"
    else
        skip "$c: no local cursor drawn here (no cursor theme): its hiding isn't seen"
    fi
}

# E6: in the session's own window, 1600x900 at 0,100, the desktop 1:1.
case_E6() {
    local m
    mouse_server E6 || return
    rt_rdp "$W/e6.rdp" "screen mode id:i:1" "dynamic resolution:i:0" "smart sizing:i:0"
    SAMPLE_FP=$RT_FP start_session E6 "$W/e6.rdp" /w:1600 /h:900 || return
    watch_mouse E6 || return
    swaymsg "[app_id=\"$APP_ID\"] floating enable, resize set 1600 900, move position 0 100" > /dev/null
    wait_win '\|0 100 1600 900\|' 5 || { fail "E6: the window didn't take 1600x900 at 0,100 ($(wins))"; return; }
    sleep 0.5
    focus_session
    # Moved for sure (it is held only once the pointer has entered the window).
    pointer @780,580 s100 @800,600 s300
    press_e6() { keys 12 50; }
    if held_checks E6 800 600 press_e6; then
        m=$(server_mark)
        pointer @1000,600 s300
        moved() { sevents "$m" mouse --moves | grep -q "^mouse 0800 1000 500$"; }
        settled 3 moved && pass "E6: released, moves are absolute again" \
            || fail "E6: no absolute move to 1000,500 after the release ($(sevents "$m" mouse rel --moves | head -3 | tr '\n' ';'))"
        nothing_held "E6: no button left down" "$m"
    fi
    end_session 0
}

# E6T: E6 in the app: the session's picture in the app's window, which holds the pointer
# when the session asks and sends it the motion. A server connection of its own.
case_E6T() {
    local m l d=$W/E6T x y w h
    # Ctrl and Alt as keys too: the app passes keys on, and the session reads them.
    ctrl_alt_m() { kb m0 s100 +29 m4 +56 m12 +50 -50 -56 m4 -29 m0 s300; }
    mouse_server E6T || return
    [ -x "$BIN/rustytsc" ] || { fail "E6T: $BIN/rustytsc is missing: scripts/cargo.sh build -p rustytsc"; return; }
    mkdir -p "$d/config/freerdp/server" "$d/data"
    cp "$W/rt.crt" "$d/config/freerdp/server/127.0.0.1_$RT_PORT.pem"
    printf 'full address:s:%s\r\nusername:s:%s\r\nscreen mode id:i:1\r\n' "$RT_HOST" "$RT_USER" > "$d/E6T.rdp"
    LOG=$d/app.log
    env XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" timeout 20 "$BIN/rustytsc" --import="$d/E6T.rdp" < /dev/null > "$d/import.log" 2>&1
    SERVER_MARK=$(server_mark)
    env XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" GDK_BACKEND=wayland setsid timeout 150 "$BIN/rustytsc" --new-instance \
        --session-binary="$BIN/rustytsc-session" --session-output=inherit --connect=E6T --credentials-fd=3 \
        3< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") {KB_IN}>&- {KB_OUT}<&- < /dev/null > "$LOG" 2>&1 &
    wait_log "session 1: connected" 40 || { fail "E6T: no connection"; tail -5 "$LOG"; return; }
    wait_win '^E6T' 10 || { fail "E6T: no window: $(wins)"; return; }
    watch_mouse E6T || return
    sleep 1
    read -r x y w h <<< "$(wins | cut -d'|' -f3)"
    x=$(( x + w / 2 )) y=$(( y + h / 2 ))
    # Over the window's own bar: nothing to hold there.
    pointer @$x,$(( y - h / 2 + 20 )) s300
    l=$(mark "$LOG")
    ctrl_alt_m
    wait_log "tab: relative mouse: move the pointer onto the picture first" 3 "$l" && ! since "$LOG" "$l" | grep -aqF "relative mouse on" \
        && pass "E6T: no lock with the pointer off the picture" || fail "E6T: off the picture: $(since "$LOG" "$l" | grep -a "relative mouse" | tr '\n' ';')"
    pointer @$(( x - 20 )),$y s100 @$x,$y s300
    held_checks E6T $x $y ctrl_alt_m || return
    m=$(server_mark)
    pointer @$(( x + 40 )),$y s300
    app_moved() { sevents "$m" mouse --moves | grep -q "^mouse 0800 "; }
    settled 3 app_moved && pass "E6T: released, moves are absolute again" || fail "E6T: no absolute move after the release"
    # Held while the window gets smaller, then larger: it is kept in the picture as it is.
    l=$(mark "$LOG")
    pointer @$x,$y s300
    ctrl_alt_m
    wait_log "kept in the window while the remote pointer shows" 3 "$l" || fail "E6T: not held for the resizes"
    for size in "1000 700" "1300 800"; do
        w=$(desktop_width)
        swaymsg "[app_id=\"$APP_ID\"] floating enable, resize set $size, move position 100 50" > /dev/null
        resized() { [ "$(desktop_width)" != "$w" ]; }
        settled 8 resized || fail "E6T: the desktop didn't follow the window to $size"
        sleep 1
        pushed_over "E6T: held in a window of ${size/ /x}, a desktop $(desktop_width) wide"
    done
    ctrl_alt_m
    swaymsg "[app_id=\"$APP_ID\"] floating disable" > /dev/null
    sleep 1
    pointer @$x,$y s300
    # The keyboard goes elsewhere (another workspace) with the pointer locked.
    remote_pointer hide E6T
    l=$(mark "$LOG")
    ctrl_alt_m
    wait_log "locked, its motion goes as deltas" 3 "$l" || fail "E6T: a second lock didn't come"
    swaymsg workspace 9 > /dev/null
    wait_log "relative mouse off" 3 "$l" && pass "E6T: let go when the window loses the keyboard" || fail "E6T: still locked without the keyboard"
    swaymsg workspace 1 > /dev/null
    sleep 0.5
    m=$(server_mark)
    pointer @$x,$(( y + 30 )) s300
    settled 3 app_moved && pass "E6T: back, moves are absolute" || fail "E6T: back, no absolute move"
    nothing_held "E6T: no button or key left down" "$m"
    grep -aqE "panicked|CRITICAL" "$LOG" && fail "E6T: in the app's log: $(grep -aE -m2 "panicked|CRITICAL" "$LOG" | tr '\n' ';')"
    smoke_term "^$BIN/rustytsc "
    smoke_term "^$BIN/rustytsc-session "
}

# E1's keys, one of each kind (evdev): letters (not the Sample's g x r i c s), digits,
# symbols, Space, Tab, Backspace, Enter, Esc, F-keys, the arrows and the block above
# them, the keypad, the modifiers alone, Print Screen, Menu. Not the lock keys (E2's),
# nor PlayPause or VolumeDown (the Sample reads only a code's low byte: they'd be g, c).
E1_KEYS="30 48 32 18 33 35 36 37 38 50 49 24 25 16 20 22 47 17 21 44 2 3 4 5 6 7 8 9 10 11
12 13 26 27 39 40 41 43 51 52 53 57 15 14 28 1 86 59 60 61 62 63 64 65 66 67 68 87 88
102 103 104 105 106 107 108 109 110 111 71 72 73 75 76 77 79 80 81 82 83 55 74 78 96 98
29 42 54 56 97 100 99 127"
# Their scancodes (crates/session/src/keymap.rs): evdev 1-88 as is, the rest extended.
declare -A E1_EXT=([96]=1C [97]=1D [98]=35 [99]=37 [100]=38 [102]=47 [103]=48 [104]=49 [105]=4B
    [106]=4D [107]=4F [108]=50 [109]=51 [110]=52 [111]=53 [127]=5D)

# E1: every key as its scancode, pressed then released; Shift held over keys; Pause (an
# E1 sequence on press, nothing on release) and Ctrl+Pause (Ctrl+Break, an extended key).
# Then a hand holding Shift and A while focus goes to another workspace and comes back:
# the server gets both released once focus left, no repeat after, nothing pressed again
# on return, and an A typed then comes without Shift.
case_E1() {
    local m a=(m0 s100) c
    focus_session
    : > "$W/e1.want"
    for c in $E1_KEYS; do
        a+=("+$c" "-$c")
        if [ -n "${E1_EXT[$c]:-}" ]; then
            printf 'key 0100 00%s\nkey 8100 00%s\n' "${E1_EXT[$c]}" "${E1_EXT[$c]}"
        else
            printf 'key 0000 %04X\nkey 8000 %04X\n' "$c" "$c"
        fi >> "$W/e1.want"
    done
    printf '%s\n' "key 0000 002A" "key 0000 001E" "key 8000 001E" "key 0000 0003" "key 8000 0003" "key 0000 0035" "key 8000 0035" "key 8000 002A" \
        "key 0200 001D" "key 0000 0045" "key 8200 001D" "key 8000 0045" \
        "key 0000 001D" "key 0100 0046" "key 8100 0046" "key 8000 001D" >> "$W/e1.want"
    m=$(server_mark)
    kb "${a[@]}" s300 +42 m1 +30 -30 +3 -3 +53 -53 m0 -42 s300 +119 -119 s300 +29 m4 s100 +119 -119 m0 -29 s300
    settled 5 events_are "$W/e1.want" "$m" key unicode sync
    same "E1: every key reaches the server as its scancode, pressed then released (Shift held over A, 2 and /; Pause; Ctrl+Break)" "$W/e1.want"
    nothing_held "E1: no key left down after typing" "$m"

    m=$(server_mark)
    kb +42 m1 s200 +30 s250
    wait_server "code:0x001E)" 3 "$m" || fail "E1: the held A didn't reach the server"
    # Away until the server has Shift let go, and a while more (a repeat would show).
    swaymsg workspace 2 > /dev/null
    wait_server "(flags:0x8000 code:0x002A)" 3 "$m"; sleep 0.6
    # Back once the focus-in has reached it.
    swaymsg workspace 1 > /dev/null
    wait_server "Client sent a synchronize event" 3 "$m"
    kb -30 -42 m0 s300 +30 -30 s300     # let go of A and Shift, then A again
    cat > "$W/e1b.py" <<'PY'
import sys
ev = [l.split() for l in open(sys.argv[1]).read().splitlines()]
down = lambda e: e[0] == "key" and not int(e[1], 16) & 0x8000
code = lambda e: e[2] if e[0] == "key" else None
show = lambda a, b: "; ".join(" ".join(e) for e in ev[a:b])
a = next((i for i, e in enumerate(ev) if down(e) and code(e) == "001E"), None)
s = next((i for i, e in enumerate(ev) if e[0] == "sync" and a is not None and i > a), None)
res = {}
if a is None or s is None:
    print("FAIL released: no held A, or no focus-in after it:", show(0, len(ev))); sys.exit()
ups = [code(e) for e in ev[a:s] if e[0] == "key" and not down(e)]
res["released"] = ({"001E", "002A"} <= set(ups), show(a, s))
r = next(i for i in range(a, s + 1) if i == s or (ev[i][0] == "key" and not down(ev[i]) and code(ev[i]) == "001E"))
res["no repeat"] = (not any(down(e) and code(e) == "001E" for e in ev[r:s]), show(r, s))
last = max(i for i, e in enumerate(ev) if down(e))
res["nothing pressed"] = (last > s and not any(down(e) for e in ev[s:last]) and code(ev[last]) == "001E", show(s, last + 1))
for k, (ok, what) in res.items():
    print(("PASS" if ok else "FAIL"), k + ":", what)
PY
    # Once the last A has reached the server (or 5 s).
    e1b_read() {
        sevents "$m" key sync > "$W/e1b.got"
        python3 "$W/e1b.py" "$W/e1b.got" > "$W/e1b.out"
        ! grep -q "^FAIL" "$W/e1b.out" && [ "$(tail -n 1 "$W/e1b.got")" = "key 8000 001E" ]
    }
    settled 5 e1b_read
    e1b() { grep -q "^PASS $1:" "$W/e1b.out" && pass "E1: $2 ($(grep "^.... $1:" "$W/e1b.out" | cut -d: -f2-))" || fail "E1: $2: $(grep "$1:" "$W/e1b.out" || cat "$W/e1b.out")"; }
    e1b released "Shift and A held when focus leaves are released on the server"
    e1b "no repeat" "no repeat once focus left"
    e1b "nothing pressed" "coming back presses nothing (the keys still held stay up); the next A has no Shift"
    nothing_held "E1: nothing left down" "$m"
}

# E2: Caps and Num Lock turned on while another workspace has focus: the server gets
# them in the focus-in on return, before the next key; Caps turned off while focused: at
# once; both off elsewhere: off on return. (sync: Num Lock 2, Caps Lock 4.)
case_E2() {
    local m r
    focus_session
    kb l0 s300
    m=$(server_mark)
    swaymsg workspace 2 > /dev/null; sleep 0.5
    kb l18 s300                         # Caps (2) and Num (16) locked elsewhere
    # Back, and the focus-in at the server (up to 3 s: a session that held it back until
    # the next key would still send it before that key).
    r=$(server_mark); swaymsg workspace 1 > /dev/null
    wait_server "Client sent a synchronize event" 3 "$r"
    kb +30 -30 s300 l16 s500            # A, then Caps off here
    swaymsg workspace 2 > /dev/null; sleep 0.5
    kb l0 s300                          # both off elsewhere
    r=$(server_mark); swaymsg workspace 1 > /dev/null
    wait_server "Client sent a synchronize event" 3 "$r"
    kb +30 -30 s300
    printf '%s\n' "sync 6" "key 0000 001E" "sync 2" "sync 0" "key 0000 001E" > "$W/e2.want"
    # The presses and the syncs (once the last A is there, or 5 s).
    e2_read() { sevents "$m" key sync > "$W/e2.all"; grep -vE "^key 8" "$W/e2.all" > "$W/got"; cmp -s "$W/e2.want" "$W/got"; }
    settled 5 e2_read
    same "E2: locks set elsewhere reach the server on return before the next key (sync 6), Caps off while focused at once (2), both off elsewhere on return (0)" "$W/e2.want"
}

# --- Sessions of their own -------------------------------------------------------------

# R5: Caps and Num Lock on, then the connection cut (--test-drop, as the live runner
# does: only a session it started, with its panel's pipes, honours it) and auto-
# reconnected, then the server's own reactivation (the Sample's g: a DesktopResize to
# 800x600). FreeRDP sends a focus-in after each activation: it must carry the locks
# (before the fix it said all off: sync 0).
case_R5() {
    local d2 g
    smoke_rdp "$W/r5.rdp" "screen mode id:i:1"
    TESTFD=1 start_session r5 "$W/r5.rdp" /w:1600 /h:900 --test-drop=tcp:8 || return
    local m0=$SERVER_MARK
    focus_session
    kb l0 s300 l18 s500                 # both on, while focused: sent at once (6)
    if ! wait_log "test: cut 1 TCP socket(s) to the server" 15; then
        fail "R5: the connection wasn't cut ($(grep -a "^test:" "$LOG" | head -2 | tr '\n' ';'))"
        kb l0 s300; end_session 0; return
    fi
    pass "R5: the connection is cut ('test: cut 1 TCP socket(s) to the server')"
    if wait_log "reconnected" 30 && has "reconnecting: attempt 1 of 20"; then
        pass "R5: it reconnects by itself ('reconnecting: attempt 1 of 20', 'reconnected')"
    else
        fail "R5: no reconnection ($(grep -a "reconnect" "$LOG" | tail -2 | tr '\n' ';'))"
        kb l0 s300; end_session 0; return
    fi
    # g only once the reconnect's focus-in has reached the server (it follows the
    # reconnection at once), so the two can't be told apart by timing alone: had the
    # reconnect sent none, the reactivation's would be the first after it. 5 s, then g
    # anyway (r5.py then says what was missing).
    r5_resynced() {
        sevents "$m0" sync desktop | python3 -c '
import sys
ev = sys.stdin.read().splitlines()
d = [i for i, e in enumerate(ev) if e.startswith("desktop ")]
sys.exit(0 if len(d) > 1 and any(e.startswith("sync ") for e in ev[d[1] + 1:]) else 1)'
    }
    settled 5 r5_resynced || fail "R5: no focus-in at the server within 5 s of the reconnect"
    kb +34 -34 s300                     # g: the server deactivates and reactivates
    # Each "desktop" is a connection (logged as it connects, not on a reactivation).
    # Each check looks only between its own two events: the reconnect's focus-in is the
    # first sync after the second connection and before g, the reactivation's the first
    # after g.
    cat > "$W/r5.py" <<'PY'
import sys
ev = open(sys.argv[1]).read().splitlines()
desk = [i for i, e in enumerate(ev) if e.startswith("desktop ")]
def first_sync(after, before=None):
    return next((e for e in ev[after + 1:before] if e.startswith("sync ")), "none")
d2 = desk[1] if len(desk) > 1 else len(ev)
before = [e for e in ev[:d2] if e.startswith("sync ")]
print("locks", "PASS" if "sync 6" in before else "FAIL", "; ".join(before))
g = next((i for i, e in enumerate(ev) if i > d2 and e == "key 0000 0022"), None)
print("reconnect", "PASS" if len(desk) > 1 and g is not None and first_sync(d2, g) == "sync 6" else "FAIL",
      first_sync(d2, g) + ("" if g is not None else " (no g at the server to bound it)"))
print("reactivation", "PASS" if g is not None and first_sync(g) == "sync 6" else "FAIL",
      "no g at the server" if g is None else first_sync(g))
# And no focus-in after the reconnect says otherwise (the locks sent, then all off).
after = [e for e in ev[d2 + 1:] if e.startswith("sync ")]
print("kept", "PASS" if after and set(after) == {"sync 6"} else "FAIL", "; ".join(after) or "none")
PY
    # Once the reactivation's focus-in is there (or 10 s), and a second more for one that
    # might follow it.
    r5_read() {
        sevents "$m0" sync key desktop > "$W/r5.got"
        python3 "$W/r5.py" "$W/r5.got" > "$W/r5.out"
        ! grep -q " FAIL" "$W/r5.out"
    }
    settled 10 r5_read; sleep 1; r5_read
    grep -c "^desktop " "$W/r5.got" | grep -qx 2 && pass "R5: two connections at the server (the first, the reconnected one)" \
        || fail "R5: $(grep -c "^desktop " "$W/r5.got") connection(s) at the server, not 2"
    r5() { grep -q "^$1 PASS" "$W/r5.out" && pass "R5: $2 ($(grep "^$1 " "$W/r5.out" | cut -d' ' -f3-))" || fail "R5: $2: $(grep "^$1 " "$W/r5.out" | cut -d' ' -f2-)"; }
    r5 locks "the locks reach the server (sync 6)"
    r5 reconnect "after the reconnect, the focus-in keeps them (sync 6)"
    r5 reactivation "after the server's reactivation too (sync 6)"
    r5 kept "and no focus-in since turns them off (every sync 6)"
    # Still there, and still typing: the locks off go at once.
    g=$(server_mark)
    kb l0 s300
    off() { sevents "$g" sync | grep -qx "sync 0"; }
    settled 5 off && kill -0 "$SPID" 2> /dev/null && pass "R5: the session goes on after both (the locks off reach the server)" \
        || fail "R5: the session didn't go on ($(tail -2 "$LOG" | tr '\n' ';'))"
    end_session 0
}

# G6: the microphone, on the file's word (audiocapturemode:i:1) and --allow=microphone
# (the file untrusted, so the allow-list is what lets it on): the backend loads, and the
# session opens no recording stream of its own accord: only a server asking does.
# Not here: the Sample never sets up its dynamic channels (its loop opens drdynvc,
# WTSVirtualChannelManagerOpen, before the client has joined it, and never again), so its
# AUDIO_INPUT never opens: the device opening, sound flowing, the stream being this
# computer's microphone and closing with the channel wait for a server of our own.
# Recording is only ever from the run's own virtual microphone (headless-env's smoke-mic,
# PULSE_SOURCE): where there is none, such as on WSLg, the sound server is the desktop's
# and its microphone is real, so nothing here records (the stream checks are skipped).
case_G6() {
    local sess probe
    smoke_rdp "$W/g6.rdp" "screen mode id:i:1" "audiocapturemode:i:1"
    export PULSE_SOURCE=smoke-mic
    TRUST=--connect-untrusted start_session g6 "$W/g6.rdp" /w:1600 /h:900 --allow=microphone
    local up=$?
    unset PULSE_SOURCE
    [ "$up" = 0 ] || return
    has "allowed from this file: [Microphone]" && pass "G6: --allow=microphone lets an untrusted file have it ('allowed from this file: [Microphone]')" \
        || fail "G6: $(grep -a "allowed from this file" "$LOG" || echo "no 'allowed from this file'")"
    # The pulse backend connects to a sound server as it loads: none, no backend.
    if ! pactl info > /dev/null 2>&1; then
        required "G6" "no sound server (pactl info fails, or no pactl): the microphone's backend can't load, nor record"
        end_session 0; return
    fi
    has "Loaded pulse backend for audin" && pass "G6: the microphone's backend loads ('Loaded pulse backend for audin')" \
        || fail "G6: no 'Loaded pulse backend for audin' ($(grep -a "audin" "$LOG" | head -3 | tr '\n' ';'))"
    if ! pactl list short sources 2> /dev/null | grep -q "smoke-mic"; then
        required "G6" "no private sound server with its virtual microphone (smoke-mic: PipeWire and WirePlumber, see headless-env.sh): the recording streams aren't checked"
        end_session 0; return
    fi
    # A process's recording streams at the sound server: the names of their sources;
    # status 1 when the sound server can't be asked.
    cat > "$W/streams.py" <<'PY'
import json, sys
outs, srcs = json.load(open(sys.argv[1])), {s["index"]: s["name"] for s in json.load(open(sys.argv[2]))}
print(" ".join(srcs.get(o.get("source"), "?") for o in outs if o.get("properties", {}).get("application.process.id") == sys.argv[3]))
PY
    streams() {
        pactl -f json list source-outputs > "$W/so.json" 2> /dev/null && pactl -f json list sources > "$W/src.json" 2> /dev/null \
            && python3 "$W/streams.py" "$W/so.json" "$W/src.json" "$1"
    }
    # That this sees a stream at all: parec's, recording smoke-mic for a moment. Without
    # parec, nothing shows the check below could fail: it isn't made.
    if ! command -v parec > /dev/null; then
        required "G6" "no parec to show a recording stream is seen: the session's isn't checked"
        end_session 0; return
    fi
    parec -d smoke-mic > /dev/null 2>&1 & probe=$!
    seen() { local s; s=$(streams "$probe") && [ -n "$s" ]; }
    if settled 3 seen; then
        pass "G6: a recording stream is seen with its process (parec's, from $(streams "$probe"))"
    else
        fail "G6: parec's recording stream isn't seen ($(streams "$probe" || echo "pactl failed")): the session's check couldn't fail"
    fi
    kill "$probe" 2> /dev/null; wait "$probe" 2> /dev/null
    sleep 2
    # The session's own process (start_session's SPID is its timeout's).
    sess=$(smoke_mine "^$BIN/rustytsc-session " | head -1)
    local found
    if [ -z "$sess" ]; then
        fail "G6: the session's process isn't found"
    elif ! found=$(streams "$sess"); then
        fail "G6: the sound server can't be asked for the session's streams (pactl failed)"
    elif [ -n "$found" ]; then
        fail "G6: the session records with nothing asking ($sess: $found)"
    else
        pass "G6: connected, the session doesn't record until the server asks"
    fi
    end_session 0
}

# B5: the full-screen connection bar (580 px wide, centred: 510 to 1090; Pin at 528,
# Statistics 564, the title 590 to 974, Minimize 1000, Restore 1036, Close 1072; 34 high).
# reveal: the pointer at the top edge brings a hidden bar down; bar_hidden: wait for it
# to slide up after the pointer left (1.5 s, then 0.5 s of sliding).
reveal() {
    local l
    l=$(mark "$LOG")
    # From below the edge: the pointer may be there already, and only a move reveals.
    pointer "@${1:-300},40" s100 "@${1:-300},0" s100
    wait_log "window: bar slides down" 3 "$l" || { fail "B5: the top edge didn't bring the bar ($2)"; return 1; }
    sleep 0.3
}
bar_hidden() {
    local l=$1
    wait_log "window: bar slides up" 4 "$l" || { fail "B5: the bar didn't hide ($2)"; return 1; }
    sleep 0.7
}
# bar_at NAME LEFT WHAT: in picture NAME, the bar spans LEFT to LEFT+580 (its body's
# colour along the top), and the desktop is beside it.
bar_at() {
    local l=$2 r=$(( $2 + 580 ))
    check "B5: $3: the bar at $l to $r" $PIX "$W/$1.ppm" near $(( l + 10 )) 1 $(( r - 10 )) 6 $BAR 12 0.9
    if [ "$l" -ge 200 ]; then
        check "B5: $3: the desktop left of it" $PIX "$W/$1.ppm" near $(( l - 190 )) 1 $(( l - 10 )) 6 $GREY 10 0.9
    else
        check "B5: $3: the desktop right of it" $PIX "$W/$1.ppm" near $(( r + 10 )) 1 $(( r + 370 )) 6 $GREY 10 0.9
    fi
}
case_B5() {
    local m l t
    smoke_rdp "$W/b5.rdp" "screen mode id:i:2" "displayconnectionbar:i:1" "pinconnectionbar:i:0" "keyboardhook:i:2"
    start_session b5 "$W/b5.rdp" --debug=window,stats || return
    m=$SERVER_MARK
    wait_win '\|1\|' 5 || { fail "B5: not in full screen ($(wins))"; end_session 0; return; }
    hover 1200 800
    bar_hidden 0 "at the start" || { end_session 0; return; }

    # A drag from the desktop across the bar is the desktop's, whole. (sway would keep the
    # pointer on the desktop anyway; KDE only does as the bar has no input area meanwhile,
    # which the log tells.) Before the mark: none of the bar's own clicks reaches the server.
    if reveal 300 "for a drag across it"; then
        l=$(mark "$LOG")
        pointer @800,500 s50 d272 s100 @800,17 s100 @820,17 s100 u272 s200
        dragged() { [ "$(sevents "$m" mouse | tr '\n' ';')" = "mouse 9000 800 500;mouse 1000 820 17;" ]; }
        settled 3 dragged && wait_log "window: bar takes the pointer again" 2 "$l" && since "$LOG" "$l" | grep -aqF "window: bar leaves the pointer to the session" \
            && pass "B5: a drag across the bar goes on, the bar leaving it the pointer" || fail "B5: a drag across the bar: $(sevents "$m" mouse | tr '\n' ';') $(since "$LOG" "$l" | grep -aF 'window: bar' | tr '\n' ';')"
        l=$(mark "$LOG")
        hover 1200 800
        bar_hidden "$l" "after the drag" || { end_session 0; return; }
    fi
    m=$(server_mark)

    # It hides about 1.5 s after it showed: the time between the two lines' arrival in the
    # log, watched from before the pointer moves (so the pointer's own time counts on
    # neither side).
    l=$(mark "$LOG")
    python3 - "$LOG" "$l" <<'PY' > "$W/b5-hide" & t=$!
import sys, time
path, mark = sys.argv[1], int(sys.argv[2])
t0 = t1 = None
end = time.monotonic() + 8
while time.monotonic() < end and t1 is None:
    lines = open(path, "rb").read().splitlines()[mark:]
    now = time.monotonic()
    down = next((i for i, x in enumerate(lines) if b"window: bar slides down" in x), None)
    if down is not None and t0 is None:
        t0 = now
    if down is not None and any(b"window: bar slides up" in x for x in lines[down + 1:]):
        t1 = now
    time.sleep(0.02)
if t0 is None or t1 is None:
    print("no 'slides down'" if t0 is None else "no 'slides up' within 8 s"); sys.exit(1)
d = t1 - t0
print("%.2f s" % d)
sys.exit(0 if 1.2 <= d <= 2.5 else 1)
PY
    sleep 0.2
    pointer @300,40 s100 @300,0
    wait "$t" && pass "B5: the top edge brings the bar, which hides again after about 1.5 s ($(cat "$W/b5-hide"))" \
        || fail "B5: the bar hid after $(cat "$W/b5-hide"), not about 1.5 s"
    sleep 0.7

    # Its title: "user @ host", centred in the space between the buttons.
    reveal 300 "for the title" && picture b5-title
    python3 - "$W/b5-title.ppm" <<'PY' > "$W/b5-title" && pass "B5: the bar shows 'user @ host' ($(cat "$W/b5-title"))" || fail "B5: the bar's title: $(cat "$W/b5-title")"
import sys
data = open(sys.argv[1], "rb").read()
magic, size, _, px = data.split(b"\n", 3)
w = int(size.split()[0])
cols = [x for x in range(590, 974) if any(min(px[(y * w + x) * 3:(y * w + x) * 3 + 3]) > 180 for y in range(8, 27))]
width = cols[-1] - cols[0] + 1 if cols else 0
# "rustytsc-test @ 127.0.0.1" in Sans Bold 10.5 is about 180 px; the host alone about 60.
print(f"text {width} px wide" + (f", {cols[0]} to {cols[-1]}" if cols else ""))
sys.exit(0 if width >= 140 else 1)
PY

    # Pin: the pin stands upright and the bar stays; again: it hides again.
    l=$(mark "$LOG")
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 528 17 272 1
    picture b5-pinned
    check "B5: pinned, the pin stands upright" $PIX "$W/b5-pinned.ppm" near 528 16 529 23 235 240 245 40 0.95
    hover 1200 800; sleep 2.5
    picture b5-pinned-away
    ! since "$LOG" "$l" | grep -aqF "window: bar slides up" && $PIX "$W/b5-pinned-away.ppm" near 520 1 1080 6 $BAR 12 0.9 > /dev/null \
        && pass "B5: pinned, the bar stays when the pointer leaves" || fail "B5: pinned, the bar hid"
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 528 17 272 1
    picture b5-unpinned
    check "B5: unpinned, the pin leans again" bash -c "$PIX '$W/b5-unpinned.ppm' near 528 16 529 23 235 240 245 40 0.95; [ \$? = 1 ]"
    l=$(mark "$LOG")
    hover 1200 800
    bar_hidden "$l" "after unpinning" && pass "B5: unpinned, it hides again"

    # Statistics: the button opens them, again closes them. With --debug=stats an overlay
    # logs its figures as it opens, then only every 5 s: so the close shows as a third
    # click opening them anew at once (had the second not closed them, the third would,
    # and nothing would come before the next 5 s). A fourth closes them.
    reveal 300 "for Statistics" || true
    l=$(mark "$LOG")
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 564 17 272 1
    if wait_log "stats: Renderer" 3 "$l"; then
        t=$(date +%s.%N)
        pass "B5: the Statistics button opens the statistics"
        timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 564 17 272 1
        l=$(mark "$LOG")
        timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 564 17 272 1
        if ! wait_log "stats: Renderer" 2 "$l"; then
            fail "B5: the second click didn't close the statistics (the third opened nothing)"
        else
            # Before the open overlay's next figures were due (5 s on), or it tells nothing.
            t=$(python3 -c "print('%.1f' % ($(date +%s.%N) - $t))")
            python3 -c "import sys; sys.exit(0 if $t < 4.5 else 1)" && pass "B5: and closes them (a click after opens them anew, $t s after the first)" \
                || fail "B5: the statistics' close: the third click's figures came $t s after the first, too late to tell from the open overlay's"
        fi
        timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 564 17 272 1
    else
        fail "B5: the Statistics button opened nothing"
    fi

    # Minimize: sway ignores it (xdg_toplevel.set_minimized), so only: nothing breaks.
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 1000 17 272 1
    sleep 1
    kill -0 "$SPID" 2> /dev/null && wait_win '\|1\|' 3 && pass "B5: Minimize does no harm here (sway doesn't minimize)" || fail "B5: after Minimize: $(wins)"

    # The window going and coming back (what restoring after a minimize does): the bar
    # shows with it.
    l=$(mark "$LOG")
    hover 1200 800
    bar_hidden "$l" "before the workspace switch" || true
    l=$(mark "$LOG")
    swaymsg workspace 2 > /dev/null; sleep 0.5
    swaymsg workspace 1 > /dev/null
    wait_log "window: bar shown: window came back" 3 "$l" && wait_log "window: bar slides down" 3 "$l" \
        && pass "B5: the bar comes back with the window ('bar shown: window came back')" || fail "B5: no bar when the window came back"
    l=$(mark "$LOG")
    bar_hidden "$l" "after it came back" || true

    # Dragged by its title from 700 to 300: its left edge goes from 510 to 110; it stays
    # there when it hides and shows again, and when full screen is left and taken again.
    reveal 300 "for the drag" || true
    pointer @700,17 s200 d272 s100 ~650,17,5,30 ~300,17,10,30 s200 u272 s300
    picture b5-dragged
    bar_at b5-dragged 110 "dragged"
    l=$(mark "$LOG")
    hover 1200 800
    bar_hidden "$l" "after the drag" || true
    reveal 300 "after the drag" && picture b5-revealed
    bar_at b5-revealed 110 "hidden and shown again, where it was put"
    keys 12 28
    wait_win '\|0\|' 5 || fail "B5: Ctrl+Alt+Enter didn't leave full screen"
    l=$(mark "$LOG")
    keys 12 28
    wait_win '\|1\|' 5 && wait_log "window: bar created" 3 "$l" || fail "B5: back in full screen, no bar"
    sleep 0.4; picture b5-recreated
    bar_at b5-recreated 110 "made anew in full screen, where it was put"
    bar_hidden "$l" "once made anew" || true

    # Restore, at its dragged place (110 + 526).
    l=$(mark "$LOG")
    reveal 300 "for Restore" || true
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 636 17 272 1
    wait_win '\|0\|' 5 && wait_log "window: bar removed (not fullscreen)" 3 "$l" && pass "B5: Restore leaves full screen for a window, the bar gone" \
        || fail "B5: Restore: $(wins)"
    # Nothing from the bar at the server means something only if the server's log is read
    # and shows the pointer at all: the moves over the desktop (hover 1200 800, B5's own)
    # must be there. Without them (the server not logging input, its lines no longer
    # matched, serverlog.py failing) an empty answer would pass for "nothing reached".
    local out
    if ! sevents "$m" desktop mouse --moves > "$W/b5.srv"; then
        fail "B5: the server's log can't be read (serverlog.py failed): the bar's clicks can't be checked"
    elif ! grep -q '^mouse 0800 ' "$W/b5.srv"; then
        fail "B5: the server logged none of the pointer's moves over the desktop: the bar's clicks can't be checked ($(head -3 "$W/b5.srv" | tr '\n' ';'))"
    elif ! out=$(sevents "$m" mouse ext rel); then
        fail "B5: the server's log can't be read (serverlog.py failed) for the bar's clicks"
    elif [ -n "$out" ]; then
        fail "B5: clicks on the bar reached the server: $(printf '%s\n' "$out" | head -3 | tr '\n' ';')"
    else
        pass "B5: clicks and the drag on the bar never reach the server (its moves over the desktop do: $(grep -c '^mouse 0800 ' "$W/b5.srv"))"
    fi
    end_session 0
}

# E5: the Windows key where shortcuts stay local (keyboardhook 2, in a window). GNOME opens
# its overview with it and shows it to the window too, so alone it must not reach the
# server (the Start menu opened as well); with a key the desktop leaves to us (sway has no
# bindings here) both go. An Alt whose window loses the keyboard goes up under a Ctrl, so
# Windows takes it for no tap of Alt. In full screen the key goes as it comes.
case_E5() {
    focus_session
    local m
    m=$(server_mark)
    kb +125 m64 s100 -125 m0 s200 +48 -48 s200
    kb +125 m64 s100 +30 -30 s100 -125 m0 s300
    printf 'key %s\n' "0000 0030" "8000 0030" "0100 005B" "0000 001E" "8000 001E" "8100 005B" > "$W/e5.want"
    settled 5 events_are "$W/e5.want" "$m" key
    same "E5: in a window the Windows key alone stays local, with A both go" "$W/e5.want"
    keys 12 28
    wait_win '\|1\|' 5 || { fail "E5: Ctrl+Alt+Enter: no full screen"; return; }
    sleep 0.5
    m=$(server_mark)
    kb +125 m64 s100 -125 m0 s200 +126 m64 s100 -126 m0 s300
    printf 'key %s\n' "0100 005B" "8100 005B" "0100 005C" "8100 005C" > "$W/e5.want"
    settled 5 events_are "$W/e5.want" "$m" key
    same "E5: in full screen both Windows keys go to the server" "$W/e5.want"
    keys 12 28
    wait_win '\|0\|' 5 || fail "E5: Ctrl+Alt+Enter didn't leave full screen"
    swaymsg "[app_id=\"$APP_ID\"] floating enable, resize set 1600 900, move position 0 100" > /dev/null
    sleep 0.5
    nothing_held "E5: no key left down" "$m"
}

case_E1_unicode() {
    local m
    smoke_rdp "$W/unicode.rdp" "screen mode id:i:1" "rustytsc local text:i:1"
    start_session unicode "$W/unicode.rdp" /w:1600 /h:900 || return
    focus_session
    kb m0 l0 s300
    m=$(server_mark)
    kb +30 -30 +29 m4 +30 -30 m0 -29 +28 -28 +57 -57 s300
    printf '%s\n' "unicode 0000 0061" "unicode 8000 0061" \
        "key 0000 001D" "key 0000 001E" "key 8000 001E" "key 8000 001D" \
        "key 0000 001C" "key 8000 001C" "key 0000 0039" "key 8000 0039" > "$W/unicode.want"
    settled 5 events_are "$W/unicode.want" "$m" key unicode
    same "E1: local text sends a as Unicode, Ctrl+A, Enter and Space as keys" "$W/unicode.want"
    nothing_held "E1: no key left down after local text and shortcuts" "$m"
    kb_stop
    VK_SYMBOLS="pc+es+inet(evdev)" kb_start || { fail "E1: Spanish keyboard failed to start"; end_session 0; return; }
    kb m0 l0 s300
    m=$(server_mark)
    kb +40 -40 +30 -30 +40 -40 +18 -18 s300
    printf '%s\n' "unicode 0000 00E1" "unicode 8000 00E1" \
        "unicode 0000 00E9" "unicode 8000 00E9" > "$W/accents.want"
    settled 3 events_are "$W/accents.want" "$m" key unicode
    same "E1: two Spanish accents send only á and é, without physical dead keys" "$W/accents.want"
    nothing_held "E1: no key left down after accents" "$m"
    m=$(server_mark)
    kb +100 m128 +3 -3 m0 -100 s300
    printf '%s\n' "unicode 0000 0040" "unicode 8000 0040" > "$W/altgr.want"
    settled 3 events_are "$W/altgr.want" "$m" key unicode
    same "E1: AltGr+2 on a Spanish keyboard sends only @, without AltGr" "$W/altgr.want"
    kb_stop
    kb_start || fail "E1: could not restore the US keyboard"
    end_session 0
}

case_E1T() {
    local m d=$W/E1T
    mouse_server E1T || return
    [ -x "$BIN/rustytsc" ] || { fail "E1T: $BIN/rustytsc is missing: scripts/cargo.sh build -p rustytsc"; return; }
    mkdir -p "$d/config/freerdp/server" "$d/data"
    cp "$W/rt.crt" "$d/config/freerdp/server/127.0.0.1_$RT_PORT.pem"
    printf 'full address:s:%s\r\nusername:s:%s\r\nscreen mode id:i:1\r\nrustytsc local text:i:1\r\n' "$RT_HOST" "$RT_USER" > "$d/E1T.rdp"
    LOG=$d/app.log
    env XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" timeout 20 "$BIN/rustytsc" --import="$d/E1T.rdp" < /dev/null > "$d/import.log" 2>&1
    env XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" GDK_BACKEND=wayland setsid timeout 100 "$BIN/rustytsc" --new-instance \
        --session-binary="$BIN/rustytsc-session" --session-output=inherit --connect=E1T --credentials-fd=3 \
        3< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") {KB_IN}>&- {KB_OUT}<&- < /dev/null > "$LOG" 2>&1 &
    wait_log "session 1: connected" 40 || { fail "E1T: no connection"; tail -5 "$LOG"; return; }
    wait_win '^E1T' 10 || { fail "E1T: no window: $(wins)"; return; }
    sleep 1
    kb m0 l0 s300
    m=$(server_mark)
    kb +30 -30 +29 m4 +46 -46 m0 -29 +100 m8 +33 -33 m0 -100 +57 -57 s300
    printf '%s\n' "unicode 0000 0061" "unicode 8000 0061" \
        "key 0000 001D" "key 0000 002E" "key 8000 002E" "key 8000 001D" \
        "key 0100 0038" "key 0000 0021" "key 8000 0021" "key 8100 0038" \
        "key 0000 0039" "key 8000 0039" > "$W/e1t.want"
    settled 5 events_are "$W/e1t.want" "$m" key unicode
    same "E1T: in the app: a as Unicode; Ctrl+C, the right Alt+F and Space as keys" "$W/e1t.want"
    kb_stop
    VK_SYMBOLS="pc+es+inet(evdev)" kb_start || { fail "E1T: Spanish keyboard failed to start"; return; }
    kb m0 l0 s500
    m=$(server_mark)
    kb +40 -40 +30 -30 +100 m128 +3 -3 m0 -100 s300
    printf '%s\n' "unicode 0000 00E1" "unicode 8000 00E1" "unicode 0000 0040" "unicode 8000 0040" > "$W/e1t.want"
    settled 5 events_are "$W/e1t.want" "$m" key unicode
    same "E1T: in the app, on a Spanish keyboard: only á and @, neither the dead key nor AltGr" "$W/e1t.want"
    nothing_held "E1T: no key left down" "$m"
    kb_stop
    kb_start || fail "E1T: could not restore the US keyboard"
    grep -aqE "panicked|CRITICAL" "$LOG" && fail "E1T: in the app's log: $(grep -aE -m2 "panicked|CRITICAL" "$LOG" | tr '\n' ';')"
    smoke_term "^$BIN/rustytsc "
    smoke_term "^$BIN/rustytsc-session "
}

# The shared session first, then the cases with sessions of their own.
for c in E3 E1 E2 E5; do
    run "$c" || continue
    if [ -z "${INPUT_UP:-}" ]; then
        input_session || break
        INPUT_UP=1
    fi
    echo "--- $c"
    "case_$c"
done
[ -n "${INPUT_UP:-}" ] && end_session 0
run E1 && case_E1_unicode
for c in E1T E6 E6T R5 G6 B5; do
    run "$c" || continue
    echo "--- $c"
    LOG=/dev/null SERVER_LOG=
    "case_$c"
done

if [ "$KEEP" = --keep ]; then
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY, the server on $SAMPLE_HOST; logs and pictures in $W"
else
    stop
fi
kill "$WATCHDOG" 2> /dev/null
[ $FAILED = 0 ] && echo "all passed (logs and pictures in $W)" || echo "some failed (logs and pictures in $W)"
exit $FAILED
