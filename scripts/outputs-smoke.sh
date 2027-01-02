#!/usr/bin/env bash
# Smoke test for several outputs and a fractional scale, without a remote computer:
# rustytsc-session (and for U16 the app) against FreeRDP's Sample server on this machine
# (tests/smoke/sample-server.sh), in a headless sway given more outputs as it goes
# (tests/smoke/outputs.sh), driven through a virtual keyboard and pointer and checked
# from the session's log (with FreeRDP's own DEBUG lines for the monitor layout it
# sends), the server's log, sway's window tree and pictures of each output
# (tests/smoke/pix.py). These are the live cases (tests/live/cases.toml) it stands in for:
#   B9   one output at 125 %: the desktop at the device size, drawn 1:1 in full screen
#        and in a window (not the remote's scale factor, which neither test server logs,
#        nor the toggles: the Sample can't resize). The window must size itself 800x480 (1000x600 over 1.25),
#        though sway first maps it at 1000x600 before the scale comes;
#   C2   multi-monitor full screen: a window per output, each showing its own monitor,
#        seamless across the edge, the pointer mapped on both;
#   R6   Ctrl held while clicking into the other monitor's window stays down at the
#        server until after the click (docs/archive/REVIEW-2026-12-19.md, finding 25: it was
#        released when focus left);
#   C5   windowed multi-monitor: one monitor, named in the title; Ctrl+Alt+PgDn/PgUp
#        switch; Ctrl+Alt+Enter brings both back. The window is made floating at
#        1000x625, so the pointer and the picture are checked through the stretch
#        (0.625), not 1:1 (only the stretch of the same aspect, not a distorted one);
#   C4   span: one remote monitor over both outputs;
#   C3   selectedmonitors: only the two chosen of three outputs (and 1,2: the primary
#        falls back, a monitor left of it);
#   U29  the desktop (sway) doesn't say which monitor is the primary one: the app asks,
#        the answer is used and kept, and isn't asked for again; with monitors reported
#        over each other it asks where they are too, and one is dragged across; without
#        the app, a session asks on its terminal, and so does --arrange;
#   B11  a full-screen start on one monitor of two, dynamic resolution off, the smaller one
#        said to be the primary: it opens there, with the pointer and the focus on the
#        other, asks the server for that monitor's size and draws it 1:1, no black bars;
#   SMALL  a small output listed first, larger ones beside it: a window of the app starts at
#        the desktop size asked for (1920x1080), not at what fits the first one; started
#        from the dialog, at what fits the output the dialog is on;
#   U16  the app's window with several monitors at mixed scales: one monitor at a time,
#        Next/Previous Monitor, edge clicks where they point (the 125 % bug), the
#        statistics' state, full screen on both and back; closing ends it.
# The Sample draws a 29x64 icon at the pointer (x + 10, y) on a 0xA0 grey desktop: that
# is what the pictures look for. Never type g, x, r, i, c or s into a session: the Sample
# acts on them.
#
# Usage: scripts/outputs-smoke.sh [--keep]
#   CASES="C3 U16" runs only those (R6 and C5 run in C2's session). It runs itself
#   inside tests/smoke/headless-env.sh (U16's app needs a private bus). Build first:
#   scripts/cargo.sh build -p rustytsc --bins -p rustytsc-session. Logs and pictures in
#   /tmp/rt-outputs (SMOKE_DIR). Interrupted (or hung up), past 10 minutes, or ended
#   early, it stops everything it started; --keep leaves its own sway, the server and
#   the logs, and headless-env keeps its bus, keyring and sound server until Ctrl+C.
#   The window and picture checks need the session's EGL path (its extra monitor windows
#   draw only through it; on CI, llvmpipe) and B9 a fractional scale: without them they
#   are skipped, unless SMOKE_REQUIRE_GPU is set (CI sets it), where they fail.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-outputs}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
SAMPLE_PORT=${SAMPLE_PORT:-33906}
source "$ROOT/tests/smoke/sample-server.sh"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
skip() { echo "SKIP: $*"; }
# check WHAT COMMAND...: pass or fail on the command's status, with its output.
check() {
    local what=$1 out
    shift
    if out=$("$@" 2>&1); then pass "$what${out:+ ($out)}"; else fail "$what${out:+ ($out)}"; fi
}
# check_shot WHAT SHOTS COMMAND...: check on pictures taken first (SHOTS: "NAME OUTPUT
# SCALE" for smoke_shot, more after ';'), taken again every half second for up to 5 s
# while the check doesn't hold (a frame not drawn yet).
check_shot() {
    local what=$1 out s i list
    IFS=';' read -ra list <<< "$2"
    shift 2
    for i in $(seq 10); do
        for s in "${list[@]}"; do smoke_shot $s; done
        out=$("$@" 2>&1) && { pass "$what${out:+ ($out)}"; return 0; }
        sleep 0.5
    done
    fail "$what${out:+ ($out)}"
}
for f in "$BIN/rustytsc" "$BIN/rustytsc-session"; do
    [ -x "$f" ] || { echo "$f is missing: scripts/cargo.sh build -p rustytsc --bins -p rustytsc-session"; exit 2; }
done
for tool in grim swaymsg python3 openssl gdbus; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

# Only this run's apps and sessions (see smoke_kill), the server and sway.
OURS="^($BIN/rustytsc|$BIN/rustytsc-session)( |$)"
# Once only: the traps below can each run it (a signal, then the exit).
stop() {
    # Once, and whole: a signal (a second Ctrl+C, the watchdog) can't cut it short, and
    # the watchdog goes first, so it can't report a stop that a normal end is making.
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "^$BIN/rustytsc( |$)"
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "$OURS"
    smoke_stop_server
    smoke_stop_sway
}
# A signal (the watchdog's TERM, a hangup), and any exit, even an early one, stop it all.
trap 'echo "interrupted: stopping the app, the sessions, the server and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
source "$ROOT/tests/smoke/outputs.sh"
smoke_build_helpers || exit 2
smoke_build_server || exit 2
# No pointer warps: sway's default (output) moves the pointer to the middle of a window
# focused on another output, a motion the session sends on, which C5 would take for its
# own hover.
smoke_start_sway <<< 'mouse_warping none' || { stop; exit 2; }
SWAY_X0=0 SWAY_Y0=0
OUT2= OUT3=
# The server's own lines (the size asked for, the pointer, the keys) are at debug level.
export WLOG_FILTER=com.freerdp.server.sample:DEBUG
smoke_start_server || { stop; exit 2; }
unset WLOG_FILTER
# Slow on llvmpipe (CI): two or three full-screen EGL windows at a time.
smoke_watchdog 600
PIX="python3 $ROOT/tests/smoke/pix.py"
GREY="160 160 160"
section() { echo "--- $1 (at ${SECONDS} s)"; }
# CASES="C2 U16" runs only those (R6 and C5 run in C2's session).
run() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }

# --- Helpers -----------------------------------------------------------------------------

# Since a mark: the lines of a log after it.
mark() { wc -l < "$1"; }
since() { tail -n +"$(( $2 + 1 ))" "$1"; }
has() { grep -aqF -- "$1" "${2:-$LOG}"; }
# want ID TEXT / never ID TEXT: the log has (hasn't) that line.
want() { has "$2" && pass "$1: '$2'" || fail "$1: no '$2'"; }
never() { has "$2" && fail "$1: '$2'" || pass "$1: no '$2'"; }
# server_since ERE: the server's lines since the session started that match.
server_since() { since "$W/server.log" "$SERVER_MARK" | grep -aE -- "$1"; }
server_has() { since "$W/server.log" "${2:-$SERVER_MARK}" | grep -aqF -- "$1"; }
# wait_server TEXT [MARK] [SECS]: until the server's log has that line since MARK (the
# session's start), up to SECS (5).
wait_server() {
    local i
    for i in $(seq $(( ${3:-5} * 5 ))); do server_has "$1" "${2:-}" && return 0; sleep 0.2; done
    return 1
}
# until_ok SECS COMMAND...: the command holds within SECS seconds (tried every 0.2 s).
until_ok() {
    local i n=$(( $1 * 5 ))
    shift
    for i in $(seq "$n"); do "$@" && return 0; sleep 0.2; done
    return 1
}
# log_has MARK TEXT: the session's log has that line since MARK.
log_has() { since "$LOG" "$1" | grep -aqF -- "$2"; }

# start_session NAME FILE ARGS...: a session on the server, signed in, its windows there
# (WINS of them, 1). Sets LOG, SPID (timeout's, which ends with the session's status) and
# WPID (the session's own, its windows'). No terminal, so a question nobody expected fails
# it at once; a session that doesn't start is stopped.
start_session() {
    local name=$1 file=$2
    shift 2
    LOG=$W/$name.log
    SERVER_MARK=$(mark "$W/server.log")
    setsid timeout 150 "$BIN/rustytsc-session" "$file" --trust-file --cert-fingerprint="$SAMPLE_FP" --credentials-fd=9 "$@" \
        9< <(printf '%s\n%s\n' "$SAMPLE_USER" "$SAMPLE_PASSWORD") < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    WPID=
    for _ in $(seq 25); do WPID=$(smoke_mine "^$BIN/rustytsc-session $file " | head -1); [ -n "$WPID" ] && break; sleep 0.2; done
    if ! smoke_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 60 || ! grep -aq "signed in to the remote computer" "$LOG"; then
        fail "$name: no sign-in"
        tail -5 "$LOG"
        kill "$SPID" 2> /dev/null
        return 1
    fi
    wait_wins "${WINS:-1}" "\|$WPID\|" 20 "$APP_ID" || { fail "$name: not ${WINS:-1} window(s) ($(wins_out "$APP_ID" | tr '\n' ';'))"; end_session > /dev/null; return 1; }
}
# end_session: close the windows as their close button does; the session disconnects
# and ends with status 0.
end_session() {
    swaymsg "[pid=$WPID] kill" > /dev/null 2>&1
    gone 0 "closing the window"
}
# gone STATUS HOW: the session ends within 10 s, with that status.
gone() {
    local i rc name
    name=$(basename "$LOG" .log)
    for i in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
    if kill -0 "$SPID" 2> /dev/null; then
        fail "$name: still running 10 s after $2"
        kill "$SPID" 2> /dev/null
        return 1
    fi
    wait "$SPID"; rc=$?
    [ "$rc" = "$1" ] && pass "$name: ended after $2 (exit $rc)" || fail "$name: exit $rc after $2, not $1"
}
# keys CON_ID MASK CODE: a key with modifiers held, in that window (the session reads
# them from the modifiers event; wlroots takes a new virtual keyboard's first event as
# its switch to it).
keys() {
    swaymsg "[con_id=$1] focus" > /dev/null
    timeout 10 "$W/vk" m0 s300 "m$2" "+$3" "-$3" m0 s300
}
# field LINE N: field N of a wins_out line (1 OUTPUT, 2 NAME, 3 FULLSCREEN, 4 RECT,
# 5 PID, 6 FOCUSED, 7 CON_ID).
field() { cut -d'|' -f"$2" <<< "$1"; }
# For wait_wins: full screen (or not) read from the FULLSCREEN field itself (FOCUSED is 0
# or 1 too).
FULL='^[^|]*\|[^|]*\|1\|'
WINDOWED='^[^|]*\|[^|]*\|0\|'
# The session's window on an output.
win_on() { wins_out "$APP_ID" | awk -F'|' -v o="$1" -v p="$WPID" '$1 == o && $5 == p' | head -1; }
# full_on OUTPUT [RECT]: the session's window there is full screen (with that rect).
full_on() {
    local w
    w=$(win_on "$1")
    [ "$(field "$w" 3)" = 1 ] && { [ -z "${2:-}" ] || [ "$(field "$w" 4)" = "$2" ]; }
}
# both_full [RECT1 RECT2]: full-screen windows on HEADLESS-1 and $OUT2 (with those rects).
both_full() { full_on HEADLESS-1 "${1:-}" && full_on "$OUT2" "${2:-}"; }

# icon NAME X Y [SX SY] [EXACT]: in the picture NAME (pix.py's pixels), the server's icon
# has its corner at (X, Y), 29x64 scaled by SX SY: within 3 px and 40% of its 960 pixels,
# or (EXACT) 29x64 within 1 px and 960 within 2%: drawn 1:1.
icon() {
    local name=$1 x=$2 y=$3 sx=${4:-1} sy=${5:-1}
    python3 - "$x" "$y" "$sx" "$sy" "${6:-}" "$($PIX "$W/$name.ppm" icon $(( x - 60 )) $(( y - 60 )) $(( x + 100 )) $(( y + 140 )))" <<'PY'
import sys
x, y, sx, sy = int(sys.argv[1]), int(sys.argv[2]), float(sys.argv[3]), float(sys.argv[4])
exact = sys.argv[5] == "exact"
found = sys.argv[6].split()
want = (x, y, x + round(29 * sx) - 1, y + round(64 * sy) - 1)
if len(found) < 5:
    print(f"no icon; expected at {list(want)}"); sys.exit(1)
count, *got = map(int, found)
n = 960 * sx * sy
if exact:
    ok = all(abs(g - w) <= 1 for g, w in zip(got, want)) and abs(count - n) <= 0.02 * n
else:
    ok = all(abs(g - w) <= 3 for g, w in zip(got, want)) and abs(count - n) <= 0.4 * n
print(f"{count} px at {got}, expected {'exactly ' if exact else 'about '}{round(n)} at {list(want)}")
sys.exit(0 if ok else 1)
PY
}

# icon_edge NAME X0 Y0 X1 Y1 LEFT TOP RIGHT: the icon's pixels in that box of the picture
# go from LEFT to RIGHT (included) and start at TOP, within 1 px: a part of the icon cut
# by the output's edge.
icon_edge() {
    python3 - "$6" "$7" "$8" "$($PIX "$W/$1.ppm" icon "$2" "$3" "$4" "$5")" <<'PY'
import sys
want = [int(v) for v in sys.argv[1:4]]
found = sys.argv[4].split()
if len(found) < 5:
    print("no icon there"); sys.exit(1)
count, x0, y0, x1, _ = map(int, found)
print(f"{count} px from {x0} to {x1}, from {y0} down; expected {want[0]} to {want[2]} from {want[1]}")
sys.exit(0 if abs(x0 - want[0]) <= 1 and abs(y0 - want[1]) <= 1 and abs(x1 - want[2]) <= 1 else 1)
PY
}
# no_icon NAME X Y: none of the icon's pixels where icon NAME X Y would look for them.
no_icon() {
    local f
    f=$($PIX "$W/$1.ppm" icon $(( $2 - 60 )) $(( $3 - 60 )) $(( $2 + 100 )) $(( $3 + 140 )))
    [ "$f" = 0 ] && echo "no icon near $2,$3" || { echo "icon pixels near $2,$3: $f"; return 1; }
}
# out_x NAME: the output's left edge in the layout.
out_x() { swaymsg -t get_outputs -r | python3 -c 'import json, sys; print(next(o["rect"]["x"] for o in json.load(sys.stdin) if o["name"] == sys.argv[1]))' "$1"; }

# What draws: the extra monitor windows need the GPU path (EGL, on llvmpipe on CI).
"$BIN/rustytsc-session" --capabilities < /dev/null > "$W/capabilities.txt" 2>&1
echo "renderer: $(grep -a 'capability gpu' "$W/capabilities.txt")"
GPU=
grep -aq "capability gpu: yes" "$W/capabilities.txt" && GPU=1
# Windows a multi-monitor session shows in full screen: one per output with the GPU
# path, else only the main one (the extras never draw, so never map).
TWO=$([ -n "$GPU" ] && echo 2 || echo 1)
# gpu_only WHAT: whether the checks that need the GPU path run. Without it they are
# skipped, or fail where SMOKE_REQUIRE_GPU says the machine has it (CI): the log checks
# around them pass without EGL too, so an EGL regression would otherwise leave all green.
# required WHAT WHY: a SKIP, or that FAIL where SMOKE_REQUIRE_GPU is set.
required() {
    if [ -n "${SMOKE_REQUIRE_GPU:-}" ]; then fail "$1: $2, where SMOKE_REQUIRE_GPU requires it"; else skip "$1 ($2)"; fi
}
gpu_only() {
    [ -n "$GPU" ] && return 0
    required "$1" "no EGL here ($(grep -a 'capability gpu' "$W/capabilities.txt")): the extra monitor windows never show"
    return 1
}

# --- B9: one output at 125 % --------------------------------------------------------------
if run B9; then
section B9
smoke_outputs MAIN:2000x1250@0,0*1.25 || fail "B9: no 125 % output"
"$BIN/rustytsc-session" --capabilities < /dev/null > "$W/b9-capabilities.txt" 2>&1
if grep -aq "capability fractional-scale: yes" "$W/b9-capabilities.txt"; then
    pass "B9: the session sees a fractional scale"
    # Full screen: the desktop at the output's device size, drawn 1:1 (a buffer at scale
    # 2 shrunk, or at 1 grown, changes the icon's 29x64 box and its pixel count).
    smoke_rdp "$W/b9full.rdp" "screen mode id:i:2" "displayconnectionbar:i:0"
    if start_session b9full "$W/b9full.rdp" --stats --debug=stats,window; then
        want B9 "connecting to 127.0.0.1 (2000x1250, fullscreen)"
        smoke_wait "$LOG" "^stats: Window     1600×1000 at scale 1\.25, fullscreen" 10 \
            && pass "B9: the window is 1600x1000 logical at scale 1.25 (its statistics)" || fail "B9: no 'stats: Window     1600×1000 at scale 1.25, fullscreen'"
        server_has "Client requested desktop: 2000x1250x" && pass "B9: the server is asked for 2000x1250" \
            || fail "B9: the server was asked for $(server_since 'Client requested desktop' | sed 's/.*desktop: //')"
        sleep 1.5
        hover 800 500
        wait_server "mouse event (flags:0x0800 pos:1000,625)" && pass "B9: the pointer at 800,500 logical is 1000,625 at the server" \
            || fail "B9: no 'pos:1000,625' at the server ($(server_since 'mouse event' | tail -1))"
        check_shot "B9: full screen, the icon 1:1 at device 1010,625" "b9-full HEADLESS-1 1.25" icon b9-full 1010 625 1 1 exact
        check "B9: full screen, the rest is the desktop" $PIX "$W/b9-full.ppm" near 0 0 2000 1250 $GREY 10 0.97 --not 0 0 1000 700 --not 1000 615 1050 700
        end_session
    fi
    # A window: the desktop's size over the scale (1000x600 at 125 % is 800x480), and 1:1
    # again. Floating, then moved to a corner on whole device pixels (multiples of 4).
    swaymsg 'for_window [title="^rustytsc B9 window$"] floating enable' > /dev/null
    smoke_rdp "$W/b9win.rdp" "screen mode id:i:1" "desktopwidth:i:1000" "desktopheight:i:600" "dynamic resolution:i:0" "smart sizing:i:0"
    if start_session b9win "$W/b9win.rdp" "--title=rustytsc B9 window" --debug=window; then
        want B9 "connecting to 127.0.0.1 (1000x600)"
        # Its own size is the desktop's over the scale, though sway first maps it at
        # 1000x600, before the scale comes (it kept that size until issue #22's fix).
        B9_OWN=
        if wait_wins 1 "\|[0-9]+ [0-9]+ 800 480\|" 5; then
            pass "B9: the window is 800x480 logical (1000x600 over 1.25)"
            B9_OWN=1
        else
            fail "B9: the window is '$(wins_out "$APP_ID" | head -1 | cut -d'|' -f4)', not 800x480 (1000x600 over 1.25)"
        fi
        # On its own size only: moved to a corner on whole device pixels (multiples of 4).
        if [ -n "$B9_OWN" ]; then
            swaymsg '[title="^rustytsc B9 window$"] move position 400 260' > /dev/null
            if wait_wins 1 "\|400 260 800 480\|" 5; then
                sleep 1
                hover 800 500
                wait_server "mouse event (flags:0x0800 pos:500,300)" && pass "B9: the window's middle is the desktop's" \
                    || fail "B9: no 'pos:500,300' at the server ($(server_since 'mouse event' | tail -1))"
                check_shot "B9: in a window, the icon 1:1 at device 1010,625" "b9-win HEADLESS-1 1.25" icon b9-win 1010 625 1 1 exact
            else
                fail "B9: the window didn't move to 400,260 ($(wins_out "$APP_ID"))"
            fi
        fi
        end_session
    fi
else
    required B9 "no fractional scale ($(grep -a 'capability fractional-scale' "$W/b9-capabilities.txt"))"
fi
fi

# --- C2, R6, C5: two outputs, one multi-monitor session -----------------------------------
# Nothing is unplugged until the last multi-output case: wlroots never gives a name back.
if run C2 || run R6 || run C5; then
section C2
smoke_outputs MAIN:1600x1000@0,0 OUT2:1600x1000@1600,0 || fail "C2: no second output"
echo "  (outputs: HEADLESS-1 and $OUT2; the pointer's box ${SWAY_W}x$SWAY_H)"
# No dynamic resolution: an output change during a session would send a new layout over
# Display Control, which the Sample lacks.
smoke_rdp "$W/c2.rdp" "screen mode id:i:2" "use multimon:i:1" "selectedmonitors:s:0,1" "displayconnectionbar:i:0" "dynamic resolution:i:0"
hover 800 500
if WINS=$TWO start_session c2 "$W/c2.rdp" --debug=window --log-filter=com.freerdp.core:DEBUG; then
    want C2 "multi-monitor across 2 monitors"
    want C2 "connecting to 127.0.0.1 (3200x1000, fullscreen)"
    # The layout on the wire, as FreeRDP's client writes it (com.freerdp.core at DEBUG;
    # 'Using RDP version' shows those lines are written at all).
    want C2 "Using RDP version"
    want C2 "MonitorCount=2"
    want C2 "Monitor[0]: top=0, left=0, bottom=999, right=1599, flags=1"
    want C2 "Monitor[1]: top=0, left=1600, bottom=999, right=3199, flags=0"
    [ "$(server_since 'Client requested desktop' | grep -c 'desktop: 3200x1000x')" = 1 ] \
        && pass "C2: the server is asked for 3200x1000 once" || fail "C2: the server was asked for: $(server_since 'Client requested desktop' | sed 's/.*desktop: //' | tr '\n' ' ')"
    if gpu_only "C2's windows and pictures"; then
        until_ok 10 both_full "0 0 1600 1000" "1600 0 1600 1000" \
            && pass "C2: one full-screen window on each output" || fail "C2: the windows: $(wins_out "$APP_ID" | tr '\n' ';')"
        sleep 2.5
        m=$(mark "$LOG")
        hover 2000 300
        wait_server "mouse event (flags:0x0800 pos:2000,300)" && pass "C2: the pointer on the second output reaches the server (2000,300)" \
            || fail "C2: no 'pos:2000,300' at the server ($(server_since 'mouse event' | tail -1))"
        until_ok 5 log_has "$m" "pointer: into the monitor window (1600x1000 logical, scale 1.00, fullscreen true) showing Some(Rect { x: 1600, y: 0, width: 1600, height: 1000 }) of 3200x1000" \
            && pass "C2: the second output's window shows the second monitor" || fail "C2: the trace: $(since "$LOG" "$m" | grep -a 'pointer: into' | tail -1)"
        check_shot "C2: the second output draws the icon at the pointer (1:1)" "c2-o2 $OUT2 1" icon c2-o2 410 300 1 1 exact
        check "C2: the second output isn't black" $PIX "$W/c2-o2.ppm" black 0 0 1600 1000 0.005
        check_shot "C2: the first output shows the desktop" "c2-o1 HEADLESS-1 1" $PIX "$W/c2-o1.ppm" near 0 0 1600 1000 $GREY 10 0.98
        # Seamless: an icon across the edge, half on each output.
        hover 1580 500
        wait_server "mouse event (flags:0x0800 pos:1580,500)" || fail "C2: no 'pos:1580,500' at the server"
        check_shot "C2: across the edge, the icon's left part on the first output" "c2-seam-o1 HEADLESS-1 1" icon_edge c2-seam-o1 1540 460 1600 600 1590 500 1599
        check_shot "C2: and its right part on the second" "c2-seam-o2 $OUT2 1" icon_edge c2-seam-o2 0 460 60 600 0 500 18
        timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 2000 300 272 1
        c2_click() { server_since "mouse event \(flags:0x(9|1)000 pos:2000,300\)" | head -2 | sed 's/.*flags:\(0x[0-9A-F]*\).*/\1/' | tr '\n' ' ' | grep -qx "0x9000 0x1000 "; }
        until_ok 5 c2_click && pass "C2: a click on the second output reaches the server there" || fail "C2: the click: $(server_since 'flags:0x[91]000' | tr '\n' ';')"

        # R6: Ctrl held from the first output's window into the second's, then a click:
        # Ctrl stays down at the server until after the click (it was released when
        # keyboard focus left the first window: docs/archive/REVIEW-2026-12-19.md, finding 25).
        section R6
        C_MAIN=$(field "$(win_on HEADLESS-1)" 7)
        hover 800 500; sleep 0.3
        swaymsg "[con_id=$C_MAIN] focus" > /dev/null; sleep 0.3
        m=$(mark "$W/server.log"); l=$(mark "$LOG")
        timeout 15 "$W/vk" m0 s300 +29 m4 s2500 -29 m0 s300 & VK=$!
        sleep 0.8
        timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 2000 300 272 1
        wait $VK
        # Ctrl's release, the last of it, at the server.
        until_ok 5 server_has "keyboard event (flags:0x8000 code:0x001D)" "$m"
        # Preconditions: the pointer went into the other window, which took the keyboard.
        since "$LOG" "$l" | grep -aq "pointer: into the monitor window" && pass "R6: the pointer went into the second output's window" \
            || fail "R6: the pointer never entered the second output's window"
        [ "$(field "$(win_on "$OUT2")" 6)" = 1 ] && pass "R6: the keyboard went with it" || fail "R6: focus: $(wins_out "$APP_ID" | tr '\n' ';')"
        since "$W/server.log" "$m" > "$W/r6-server.log"
        if r6=$(python3 - "$W/r6-server.log" <<'PY'
import re, sys
ev = []
for line in open(sys.argv[1], encoding="utf-8", errors="replace"):
    k = re.search(r"keyboard event \(flags:0x([0-9A-F]+) code:0x001D\)", line)
    c = re.search(r"mouse event \(flags:0x9000 pos:2000,300\)", line)
    if k:
        ev.append("ctrl-up" if int(k.group(1), 16) & 0x8000 else "ctrl-down")
    elif c:
        ev.append("click")
print(" ".join(ev))
ok = ev and "click" in ev and "ctrl-up" in ev and ev.index("ctrl-down") < ev.index("click") < ev.index("ctrl-up") and ev.count("ctrl-up") == 1 if "ctrl-down" in ev else False
sys.exit(0 if ok else 1)
PY
        ); then
            pass "R6: Ctrl went down, came up once, and only after the click ($r6)"
        else
            fail "R6: Ctrl and the click at the server ($r6)"
        fi

        # C5: Ctrl+Alt+Enter leaves full screen for one window showing one monitor, named
        # in its title; Ctrl+Alt+PgDn and PgUp switch it; Ctrl+Alt+Enter brings both back.
        section C5
        m=$(mark "$W/server.log"); l=$(mark "$LOG")
        keys "$C_MAIN" 12 28
        if wait_wins 1 "$WINDOWED" 10 "$APP_ID"; then
            pass "C5: Ctrl+Alt+Enter leaves full screen for one window"
            # Floating, at another size than the output's: tiled, it fills the output, so
            # the monitor is drawn 1:1 and a pointer or picture check can't tell whether
            # the session stretches it to the window. At 1000x625 both go through 0.625.
            con=$(field "$(wins_out "$APP_ID")" 7)
            swaymsg "[con_id=$con] floating enable, resize set 1000 625, move position 100 100" > /dev/null
            wait_wins 1 "\|[0-9]+ 100 1000 625\|" 5 "$APP_ID" && pass "C5: the window takes 1000x625, floating" \
                || fail "C5: the window isn't floating at 1000x625 ($(wins_out "$APP_ID" | tr '\n' ';'))"
            w=$(wins_out "$APP_ID"); read -r wx wy ww wh <<< "$(field "$w" 4)"
            out=$(field "$w" 1); ox=$(out_x "$out")
            echo "  (the window: $wx $wy $ww $wh on $out)"
            # Where the icon goes in the output's picture: the pointer at window-local
            # (LX, LY) is remote (LX*1600/ww, LY*1000/wh) of the monitor shown, the icon
            # 10 px right of it, the monitor stretched to the window.
            icon_in_window() {
                python3 -c 'import sys; wx, wy, ww, wh, lx, ly = map(int, sys.argv[1:]); X, Y = lx * 1600 // ww, ly * 1000 // wh; print(round(wx + (X + 10) * ww / 1600), round(wy + Y * wh / 1000), ww / 1600, wh / 1000)' \
                    $(( wx - ox )) "$wy" "$ww" "$wh" "$1" "$2"
            }
            wait_wins 1 "\|127\.0\.0\.1 - Remote Desktop Connection \(monitor 1 of 2\)\|" 5 "$APP_ID" && pass "C5: its title says monitor 1 of 2" \
                || fail "C5: the title is '$(field "$(wins_out "$APP_ID")" 2)'"
            since "$LOG" "$l" | grep -aq "window: configure fullscreen=false" && pass "C5: configured windowed" || fail "C5: no 'window: configure fullscreen=false'"
            sleep 1.5
            # A point off the middle (the middle, 800,500, is where a pointer warp or an
            # unscaled mapping would put it too), marked just before: only this motion.
            lx=250 ly=125
            want_x=$(( lx * 1600 / ww )); want_y=$(( ly * 1000 / wh ))
            p=$(mark "$W/server.log")
            hover $(( wx + lx )) $(( wy + ly ))
            wait_server "mouse event (flags:0x0800 pos:$want_x,$want_y)" "$p" && pass "C5: $lx,$ly in the window is monitor 1's $want_x,$want_y" \
                || fail "C5: no 'pos:$want_x,$want_y' ($(since "$W/server.log" "$p" | grep -a 'mouse event' | tail -1))"
            check_shot "C5: monitor 1 drawn, the icon at the pointer, scaled to the window" "c5-m1 $out 1" icon c5-m1 $(icon_in_window "$lx" "$ly")
            keys "$con" 12 109
            wait_wins 1 "\|127\.0\.0\.1 - Remote Desktop Connection \(monitor 2 of 2\)\|" 5 "$APP_ID" && pass "C5: Ctrl+Alt+PgDn shows monitor 2 (the title says so)" \
                || fail "C5: after Ctrl+Alt+PgDn the title is '$(field "$(wins_out "$APP_ID")" 2)'"
            # Monitor 2 in the window: the pointer hasn't moved since, so the server's icon
            # is still on monitor 1, where it was drawn in the window a moment ago: gone
            # from there now. And the window isn't black.
            read -r ix iy _ <<< "$(icon_in_window "$lx" "$ly")"
            check_shot "C5: monitor 2 drawn in the window (the icon, still on monitor 1, has left it)" "c5-m2a $out 1" no_icon c5-m2a "$ix" "$iy"
            check "C5: and the window isn't black" $PIX "$W/c5-m2a.ppm" black $(( wx - ox )) "$wy" $(( wx - ox + ww )) $(( wy + wh )) 0.005
            sleep 1
            lx=750 ly=500
            want_x=$(( 1600 + lx * 1600 / ww )); want_y=$(( ly * 1000 / wh ))
            p=$(mark "$W/server.log")
            hover $(( wx + lx )) $(( wy + ly ))
            wait_server "mouse event (flags:0x0800 pos:$want_x,$want_y)" "$p" && pass "C5: $lx,$ly in the window is now monitor 2's $want_x,$want_y" \
                || fail "C5: no 'pos:$want_x,$want_y' ($(since "$W/server.log" "$p" | grep -a 'mouse event' | tail -1))"
            check_shot "C5: on monitor 2, the icon at the pointer, scaled to the window" "c5-m2 $out 1" icon c5-m2 $(icon_in_window "$lx" "$ly")
            keys "$con" 12 104
            wait_wins 1 "\|127\.0\.0\.1 - Remote Desktop Connection \(monitor 1 of 2\)\|" 5 "$APP_ID" && pass "C5: Ctrl+Alt+PgUp goes back to monitor 1" \
                || fail "C5: after Ctrl+Alt+PgUp the title is '$(field "$(wins_out "$APP_ID")" 2)'"
            keys "$con" 12 28
            if wait_wins 2 "$FULL" 10 "$APP_ID"; then
                pass "C5: Ctrl+Alt+Enter brings both monitors back in full screen"
                until_ok 5 both_full && pass "C5: one on each output" || fail "C5: the windows: $(wins_out "$APP_ID" | tr '\n' ';')"
                check_shot "C5: the first output isn't black" "c5-back-o1 HEADLESS-1 1" $PIX "$W/c5-back-o1.ppm" black 0 0 1600 1000 0.005
                check_shot "C5: the second output isn't black" "c5-back-o2 $OUT2 1" $PIX "$W/c5-back-o2.ppm" black 0 0 1600 1000 0.005
            else
                fail "C5: not back to two full-screen windows ($(wins_out "$APP_ID" | tr '\n' ';'))"
            fi
            for code in 001C 0051 0049; do
                since "$W/server.log" "$m" | grep -aq "code:0x$code" && fail "C5: the key 0x$code reached the server" || pass "C5: 0x$code stayed local"
            done
        else
            fail "C5: still in full screen after Ctrl+Alt+Enter ($(wins_out "$APP_ID" | tr '\n' ';'))"
        fi
    fi
    # One connection all along, and no layout change sent (the outputs stayed put).
    [ "$(server_since 'Client requested desktop' | wc -l)" = 1 ] && ! has reconnected && pass "C2: one connection all along" \
        || fail "C2: $(server_since 'Client requested desktop' | wc -l) connections, or a reconnection"
    grep -aqE "^(monitors changed|monitor layout):" "$LOG" && fail "C2: the layout changed during the session" || pass "C2: the layout stayed"
    end_session
fi
fi

# --- C4: span over both -------------------------------------------------------------------
if run C4; then
section C4
smoke_outputs MAIN:1600x1000@0,0 OUT2:1600x1000@1600,0 || fail "C4: no second output"
smoke_rdp "$W/c4.rdp" "screen mode id:i:2" "span monitors:i:1" "selectedmonitors:s:0,1" "displayconnectionbar:i:0" "dynamic resolution:i:0"
hover 800 500
if WINS=$TWO start_session c4 "$W/c4.rdp" --debug=window --log-filter=com.freerdp.core:DEBUG; then
    want C4 "spanning across 2 monitors"
    want C4 "connecting to 127.0.0.1 (3200x1000, fullscreen)"
    # One plain desktop: no monitor block on the wire (FreeRDP's DEBUG lines are on).
    want C4 "Using RDP version"
    never C4 "MonitorCount="
    never C4 "Monitor["
    never C4 "multi-monitor across"
    [ "$(server_since 'Client requested desktop' | grep -c 'desktop: 3200x1000x')" = 1 ] \
        && pass "C4: the server is asked for 3200x1000 once" || fail "C4: the server was asked for: $(server_since 'Client requested desktop' | sed 's/.*desktop: //' | tr '\n' ' ')"
    if gpu_only "C4's windows and pictures"; then
        until_ok 10 both_full "0 0 1600 1000" "1600 0 1600 1000" \
            && pass "C4: a full-screen window on each output" || fail "C4: the windows: $(wins_out "$APP_ID" | tr '\n' ';')"
        sleep 2.5
        hover 2000 300
        wait_server "mouse event (flags:0x0800 pos:2000,300)" && pass "C4: the pointer on the second output is at 2000,300 of the one desktop" \
            || fail "C4: no 'pos:2000,300' at the server ($(server_since 'mouse event' | tail -1))"
        check_shot "C4: the second output draws the desktop's right half (the icon at the pointer)" "c4-o2 $OUT2 1" icon c4-o2 410 300 1 1 exact
        # The first output draws the left half: not the icon there (as it would showing
        # the same as the second), grey, and an icon across the edge cut in two.
        smoke_shot c4-o1 HEADLESS-1 1
        check "C4: the first output doesn't show the right half (no icon at 410,300)" no_icon c4-o1 410 300
        check "C4: the first output shows the desktop" $PIX "$W/c4-o1.ppm" near 0 0 1600 1000 $GREY 10 0.98
        hover 1580 500
        wait_server "mouse event (flags:0x0800 pos:1580,500)" || fail "C4: no 'pos:1580,500' at the server"
        check_shot "C4: across the edge, the icon's left part on the first output" "c4-seam-o1 HEADLESS-1 1" icon_edge c4-seam-o1 1540 460 1600 600 1590 500 1599
        check_shot "C4: and its right part on the second" "c4-seam-o2 $OUT2 1" icon_edge c4-seam-o2 0 460 60 600 0 500 18
    fi
    end_session
fi
fi

# --- C3: three outputs, two chosen ------------------------------------------------------
if run C3; then
section C3
smoke_outputs MAIN:1600x1000@0,0 OUT2:1280x720@1600,0 OUT3:1024x768@0,1000 || fail "C3: no third output"
echo "  (outputs: HEADLESS-1, $OUT2 and $OUT3; the pointer's box ${SWAY_W}x$SWAY_H)"
# The ids the session gives the outputs (as /l lists them) are in reading order: those
# selectedmonitors names. /l against sway's own list (as C1 does).
cat > "$W/outputs.py" <<'PY'
import json, sys
outs = [o for o in json.load(sys.stdin) if o.get("active")]
outs.sort(key=lambda o: (o["rect"]["y"], o["rect"]["x"]))
prim = next((o for o in outs if o["rect"]["x"] == 0 and o["rect"]["y"] == 0), outs[0])
for i, o in enumerate(outs):
    m, r = o["current_mode"], o["rect"]
    extra = " primary" if o is prim else ""
    print("%d: %dx%d at %d,%d (logical %dx%d, scale %.2f)%s %s" % (i, m["width"], m["height"], r["x"], r["y"], r["width"], r["height"], m["width"] / r["width"], extra, o["name"]))
PY
"$BIN/rustytsc-session" /l < /dev/null > "$W/c3-list.out" 2> "$W/c3-list.err"
swaymsg -t get_outputs -r | python3 "$W/outputs.py" > "$W/c3-list.want"
diff "$W/c3-list.want" "$W/c3-list.out" > /dev/null && head -3 "$W/c3-list.out" | grep -q "^2: 1024x768 at 0,1000 .* $OUT3\$" \
    && pass "C3: /l gives ids 0, 1, 2 to HEADLESS-1, $OUT2, $OUT3" || { fail "C3: /l:"; diff "$W/c3-list.want" "$W/c3-list.out"; }
smoke_rdp "$W/c3.rdp" "screen mode id:i:2" "use multimon:i:1" "selectedmonitors:s:0,1" "displayconnectionbar:i:0" "dynamic resolution:i:0"
hover 800 500
if WINS=$TWO start_session c3 "$W/c3.rdp" --debug=window --log-filter=com.freerdp.core:DEBUG; then
    want C3 "multi-monitor across 2 monitors"
    want C3 "connecting to 127.0.0.1 (2880x1000, fullscreen)"
    want C3 "Using RDP version"
    want C3 "MonitorCount=2"
    want C3 "Monitor[0]: top=0, left=0, bottom=999, right=1599, flags=1"
    want C3 "Monitor[1]: top=0, left=1600, bottom=719, right=2879, flags=0"
    never C3 "Monitor[2]"
    server_has "Client requested desktop: 2880x1000x" && pass "C3: the server is asked for 2880x1000" \
        || fail "C3: the server was asked for $(server_since 'Client requested desktop' | sed 's/.*desktop: //')"
    if gpu_only "C3's windows"; then
        c3_wins() { [ -n "$(win_on HEADLESS-1)" ] && [ -n "$(win_on "$OUT2")" ] && [ -z "$(win_on "$OUT3")" ]; }
        until_ok 5 c3_wins && pass "C3: windows on HEADLESS-1 and $OUT2, none on $OUT3" || fail "C3: the windows: $(wins_out "$APP_ID" | tr '\n' ';')"
        sleep 1.5
        hover 2240 360
        wait_server "mouse event (flags:0x0800 pos:2240,360)" && pass "C3: the middle of $OUT2 is 2240,360 at the server" \
            || fail "C3: no 'pos:2240,360' ($(server_since 'mouse event' | tail -1))"
        n=$(server_since 'mouse event' | wc -l)
        hover 500 1300; sleep 1
        [ "$(server_since 'mouse event' | wc -l)" = "$n" ] && pass "C3: nothing of ours on $OUT3 (no pointer there reaches the server)" \
            || fail "C3: the pointer on $OUT3 reached the server ($(server_since 'mouse event' | tail -1))"
    fi
    end_session
fi
# C3b: monitors 1 and 2: the primary (HEADLESS-1) isn't among them, so the first chosen
# is; $OUT3 is left of and below it on the remote.
smoke_rdp "$W/c3b.rdp" "screen mode id:i:2" "use multimon:i:1" "selectedmonitors:s:1,2" "displayconnectionbar:i:0" "dynamic resolution:i:0"
hover 800 500
if WINS=$TWO start_session c3b "$W/c3b.rdp" --debug=window --log-filter=com.freerdp.core:DEBUG; then
    want "C3 (1,2)" "multi-monitor across 2 monitors"
    want "C3 (1,2)" "connecting to 127.0.0.1 (2304x1488, fullscreen)"
    want "C3 (1,2)" "Monitor[0]: top=0, left=0, bottom=719, right=1279, flags=1"
    want "C3 (1,2)" "Monitor[1]: top=720, left=-1024, bottom=1487, right=-1, flags=0"
    if gpu_only "C3b's windows"; then
        c3b_wins() { [ -z "$(win_on HEADLESS-1)" ] && [ -n "$(win_on "$OUT2")" ] && [ -n "$(win_on "$OUT3")" ]; }
        until_ok 5 c3b_wins && pass "C3 (1,2): windows on $OUT2 and $OUT3, none on HEADLESS-1" || fail "C3 (1,2): the windows: $(wins_out "$APP_ID" | tr '\n' ';')"
        sleep 1.5
        hover 500 1300
        wait_server "mouse event (flags:0x0800 pos:500,1020)" && pass "C3 (1,2): a point on $OUT3 maps left of the primary (500,1020)" \
            || fail "C3 (1,2): no 'pos:500,1020' ($(server_since 'mouse event' | tail -1))"
    fi
    end_session
fi
smoke_unplug OUT3
fi

# --- U29: which monitor is the primary one, and where they are, asked for ------------------
if run U29; then
section U29
Q=$W/U29
LOG=$Q/app.log
mkdir -p "$Q/config" "$Q/data"
: > "$LOG"
smoke_trust_server "$Q/config"
u29() { env XDG_CONFIG_HOME="$Q/config" XDG_DATA_HOME="$Q/data" GDK_BACKEND=wayland "$@"; }
# u29_start: the app, connecting to its one connection over all the monitors.
u29_start() {
    # (Its window opens on the output in focus, which an earlier case may have moved; the
    # pictures are of this one.)
    swaymsg "focus output HEADLESS-1" > /dev/null
    u29_mark=$(mark "$LOG")
    env XDG_CONFIG_HOME="$Q/config" XDG_DATA_HOME="$Q/data" GDK_BACKEND=wayland \
        setsid "$BIN/rustytsc" --new-instance --session-binary="$BIN/rustytsc-session" --session-output=inherit --connect=U29 \
        --credentials-fd=3 3< <(printf '%s\n%s\n' "$SAMPLE_USER" "$SAMPLE_PASSWORD") >> "$LOG" 2>&1 < /dev/null &
    APP=$!
}
app_titles_u29() { wins_out | cut -d'|' -f2 | tr '\n' ';'; }
u29_said() { until_ok "$1" log_has "$u29_mark" "$2"; }
# u29_stop: the app's windows closed, as by their close button (killed, it would leave its
# session a window of its own).
u29_stop() {
    local i
    for i in $(seq 50); do
        # (Again now and then: its window may not have been there yet.)
        [ $(( i % 10 )) = 1 ] && swaymsg "[pid=$APP] kill" > /dev/null 2>&1
        [ -z "$(smoke_mine "^$BIN/rustytsc")" ] && return 0
        sleep 0.2
    done
    fail "U29: the app or its session still runs: $(app_titles_u29)"
    smoke_kill KILL "^$BIN/rustytsc"
}
# u29_blue: bx0 by0 bx1 by1, the primary monitor in the question's picture (its blue).
u29_blue() {
    smoke_shot u29 HEADLESS-1 1
    read -r bx0 by0 bx1 by1 <<< "$(python3 "$ROOT/tests/smoke/pix.py" "$W/u29.ppm" find 400 100 1200 900 28 112 217 10)"
    [ -n "$by1" ]
}
# u29_type_y N: N typed as the last monitor's top edge. Its field is found from the "Use
# This" button, filled with the accent colour, the lowest thing in the question: the
# field is some 68 above the button's middle, over its middle.
u29_type_y() {
    local x0 y0 x1 y1 c
    smoke_shot u29 HEADLESS-1 1
    read -r x0 y0 x1 y1 <<< "$(python3 "$ROOT/tests/smoke/pix.py" "$W/u29.ppm" find 400 700 1200 900 $(python3 "$ROOT/tests/smoke/pix.py" "$W/u29.ppm" at 820 788) 4)"
    click $(( x0 + 78 )) $(( (y0 + y1) / 2 - 68 )) 3
    type_text "$1"
}
smoke_outputs MAIN:1600x1000@0,0 OUT2:1280x720@1600,0 || fail "U29: the outputs"
printf 'full address:s:%s\r\nusername:s:%s\r\nuse multimon:i:1\r\nscreen mode id:i:1\r\nsmart sizing:i:1\r\n' "$SAMPLE_HOST" "$SAMPLE_USER" > "$Q/U29.rdp"
u29 timeout 20 "$BIN/rustytsc" --import="$Q/U29.rdp" < /dev/null > "$Q/import.log" 2>&1
grep -aq "1 connection added." "$Q/import.log" || fail "U29: the import: $(tail -1 "$Q/import.log")"
u29 "$BIN/rustytsc-session" --list-devices < /dev/null 2> /dev/null | grep -qP '^arrangement\tguess$' && pass "U29: the primary monitor is a guess" || fail "U29: --list-devices doesn't say it guesses"

u29_start
if u29_said 15 "session 1: asks which monitor is the primary one" && until_ok 5 u29_blue; then
    pass "U29: the app asks which monitor is the primary one"
    # The other monitor in the picture, right of the blue one.
    click $(( bx1 + 40 )) $(( by0 + 20 ))
    old=$bx0
    until_ok 5 u29_blue && [ "$bx0" -gt "$old" ] && pass "U29: a click on the other one in the picture chooses it" || fail "U29: the blue one is at '$bx0', it was at $old"
    alt 22                              # Use This
    u29_said 5 "monitors: $OUT2 is the primary one, as you say" && pass "U29: the answer is used" || fail "U29: no 'monitors: $OUT2 is the primary one'"
    u29_said 30 "session 1: connected" && pass "U29: then it connects" || fail "U29: no connection"
    KEY="HEADLESS-1:1600x1000@0,0 $OUT2:1280x720@1600,0"
    printf '%s\t1\t-\n' "$KEY" | cmp -s - "$Q/config/rustytsc/monitors" && pass "U29: the answer is kept" || fail "U29: kept: $(cat -A "$Q/config/rustytsc/monitors" 2> /dev/null)"
else
    fail "U29: no question"; tail -5 "$LOG"
fi
u29_stop
u29 "$BIN/rustytsc-session" /l < /dev/null 2> /dev/null | grep -q " primary $OUT2\$" && pass "U29: /l has $OUT2 as the primary one" || fail "U29: /l doesn't have $OUT2 as the primary one"
u29_start
u29_said 30 "session 1: connected" && ! log_has "$u29_mark" "session 1: asks" && pass "U29: connecting again asks nothing" || fail "U29: the second connection: $(since "$LOG" "$u29_mark" | grep -a '^session 1' | tr '\n' ';')"
u29_stop

# Over each other (below the question), as no two monitors are: their places are asked
# for too.
smoke_outputs MAIN:1600x1000@0,0 OUT2:1280x720@0,900 || fail "U29: the outputs over each other"
u29_start
if u29_said 15 "session 1: asks where the monitors are" && until_ok 5 u29_blue; then
    pass "U29: with monitors over each other, the app asks where they are"
    # The second one, shown right of the first (its width 0.8 of it): dragged to its left.
    x=$(( bx1 + 40 )) y=$(( by0 + 20 ))
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" @$x,$y s100 d272 s100 "~$(( x - (bx1 - bx0) * 9 / 5 )),$(( y + 3 ))" s100 u272
    sleep 0.5
    old=$bx0
    until_ok 5 u29_blue && [ "$bx0" -gt "$old" ] && pass "U29: dragged to the left, it stays there" || fail "U29: after the drag the primary one is at '$bx0', it was at $old"
    # And 100 higher than the other: its Y, typed (where the field was measured, in
    # libadwaita 1.9; an older one lays the question out differently).
    top=0 high=1000
    # (The program's own, which in the AppImage isn't the system's.)
    adw=$(ldd "$(readlink -f "$BIN/rustytsc")" | awk '$1 == "libadwaita-1.so.0" { print $3 }')
    if [ "$(python3 -c 'import ctypes, sys; print(ctypes.CDLL(sys.argv[1]).adw_get_minor_version())' "$adw" 2> /dev/null || echo 5)" -gt 5 ]; then
        top=-100 high=1100
        u29_type_y $top
    else
        skip "U29: a typed position (this libadwaita's layout isn't measured)"
    fi
    alt 22
    u29_said 5 "monitors: HEADLESS-1 is the primary one, as you say, and they lie as you say" && pass "U29: both answers are used" || fail "U29: the answer: $(since "$LOG" "$u29_mark" | grep -a '^monitors: ' | tail -1)"
    u29_said 30 "connecting to 127.0.0.1 (2880x$high)" && pass "U29: the desktop covers both, side by side (2880x$high)" || fail "U29: $(since "$LOG" "$u29_mark" | grep -a '^connecting to' | tail -1)"
    tail -1 "$Q/config/rustytsc/monitors" | grep -qP "\\t0\\t1280,0 0,$top\$" && pass "U29: the places are kept" || fail "U29: kept: $(tail -1 "$Q/config/rustytsc/monitors" | cat -A)"
else
    fail "U29: no question where the monitors are"; tail -5 "$LOG"
fi
u29_stop
# On a terminal: the other way round.
u29 python3 "$ROOT/tests/smoke/pty-run.py" "$Q/arrange.log" 20 --answer "Positions" "0,0 1700,-200" --answer "primary monitor's number" 1 -- "$BIN/rustytsc-session" --arrange \
    && tail -1 "$Q/config/rustytsc/monitors" | grep -qP '\t1\t0,0 1700,-200$' && [ "$(wc -l < "$Q/config/rustytsc/monitors")" = 2 ] \
    && pass "U29: --arrange asks for exact positions on a terminal, and replaces the answer" || { fail "U29: --arrange:"; tail -5 "$Q/arrange.log"; cat -A "$Q/config/rustytsc/monitors"; }
# A session without the app, on a terminal: asked there, once. (Without a terminal it is
# only a note: C2 to C5 connect so.)
rm "$Q/config/rustytsc/monitors"
u29_direct() {
    u29_mark=$(mark "$LOG")
    u29 python3 "$ROOT/tests/smoke/pty-run.py" "$LOG" 40 --answer "primary monitor's number" 1 -- \
        "$BIN/rustytsc-session" "$Q/U29.rdp" --trust-file --cert-fingerprint="$SAMPLE_FP" --credentials-fd=9 \
        9< <(printf '%s\n%s\n' "$SAMPLE_USER" "$SAMPLE_PASSWORD") < /dev/null > /dev/null 2>&1 &
    APP=$!
    u29_said 30 "signed in to the remote computer"
}
u29_direct_stop() {
    local i
    for i in $(seq 50); do
        [ $(( i % 10 )) = 1 ] && swaymsg "[app_id=$APP_ID] kill" > /dev/null 2>&1
        kill -0 "$APP" 2> /dev/null || return 0
        sleep 0.2
    done
    fail "U29: the session on a terminal still runs"
    smoke_kill KILL "^$BIN/rustytsc"
}
smoke_outputs MAIN:1600x1000@0,0 OUT2:1280x720@1600,0 || fail "U29: the outputs side by side again"
u29_direct && log_has "$u29_mark" "monitors: $OUT2 is the primary one, as you say" && pass "U29: without the app, a session asks on its terminal" \
    || fail "U29: the session on a terminal: $(since "$LOG" "$u29_mark" | grep -a 'monitor\|pty-run' | tail -3 | tr '\n' ';')"
u29_direct_stop
u29_direct && ! log_has "$u29_mark" "primary monitor's number" && pass "U29: and only once" || fail "U29: the session on a terminal asked again"
u29_direct_stop
grep -aq panicked "$LOG" && fail "U29: a panic (see $LOG)"
LOG=/dev/null
fi

# --- B11: a full-screen start on one monitor of two --------------------------------------
if run B11; then
section B11
smoke_outputs MAIN:1600x1000@0,0 OUT2:1280x720@1600,0 || fail "B11: the outputs"
# (Which one is primary, said before, as U29 keeps it: sway doesn't tell.)
mkdir -p "$W/B11/rustytsc"
printf 'HEADLESS-1:1600x1000@0,0 %s:1280x720@1600,0\t1\t-\n' "$OUT2" > "$W/B11/rustytsc/monitors"
smoke_rdp "$W/b11.rdp" "screen mode id:i:2" "dynamic resolution:i:0" "displayconnectionbar:i:0"
# The pointer and the focus are on the other one, where sway would put a new window.
swaymsg "focus output HEADLESS-1" > /dev/null
hover 800 500
if XDG_CONFIG_HOME=$W/B11 start_session b11 "$W/b11.rdp"; then
    want B11 "connecting to 127.0.0.1 (1280x720, fullscreen)"
    [ "$(server_since 'Client requested desktop' | sed 's/.*desktop: \([0-9]*x[0-9]*\)x.*/\1/')" = 1280x720 ] && pass "B11: the server is asked for that monitor's size, once" \
        || fail "B11: the server was asked for: $(server_since 'Client requested desktop' | sed 's/.*desktop: //' | tr '\n' ' ')"
    until_ok 10 full_on "$OUT2" "1600 0 1280 720" && pass "B11: full screen on the primary monitor ($OUT2), with the pointer and the focus on the other" \
        || fail "B11: the windows: $(wins_out "$APP_ID" | tr '\n' ';')"
    hover 2240 360
    wait_server "mouse event (flags:0x0800 pos:640,360)" && pass "B11: its middle is the desktop's" || fail "B11: no 'pos:640,360' at the server ($(server_since 'mouse event' | tail -1))"
    check_shot "B11: the icon at the pointer, 1:1" "b11 $OUT2 1" icon b11 650 360 1 1 exact
    check "B11: the desktop fills it, no black bars" $PIX "$W/b11.ppm" near 0 0 1280 720 $GREY 10 0.98
    check "B11: no black anywhere" $PIX "$W/b11.ppm" black 0 0 1280 720 0.005
    end_session
fi
fi

# --- SMALL: a window of the app beside a small first output -------------------------------
# small NAME WANT ARGS...: the app started so (ARGS), its session asks the server for a
# desktop of WANT (a pattern), and for no other once it shows. small_go runs once the app is up.
small() {
    local name=$1 want=$2 i app got
    shift 2
    LOG=$S/$name.log
    SERVER_MARK=$(mark "$W/server.log")
    env XDG_CONFIG_HOME="$S/config" XDG_DATA_HOME="$S/data" GDK_BACKEND=wayland RUSTYTSC_DEBUG=host setsid "$BIN/rustytsc" --new-instance \
        --session-binary="$BIN/rustytsc-session" --session-output=inherit "$@" \
        --credentials-fd=3 3< <(printf '%s\n%s\n' "$SAMPLE_USER" "$SAMPLE_PASSWORD") > "$LOG" 2>&1 < /dev/null &
    app=$!
    small_go
    if smoke_wait "$LOG" "session 1: connected" 40; then
        sleep 1
        got=$(grep -a "^connecting to" "$LOG")
        [[ $got == "connecting to 127.0.0.1 ("$want")" ]] && pass "SMALL: $name: the session starts at the size asked for ($got)" || fail "SMALL: $name: '$got', not $want"
        got=$(grep -a "^host: Size { width: " "$LOG" | sed 's/.*width: \([0-9]*\), height: \([0-9]*\), .*/\1x\2/' | sort -u | tr '\n' ' ')
        [[ $got == $want" " ]] && pass "SMALL: $name: its window has room for just that" || fail "SMALL: $name: the window's sizes: $got, not $want"
        got=$(server_since 'Client requested desktop' | sed 's/.*desktop: \([0-9]*x[0-9]*\)x.*/\1/' | tr '\n' ' ')
        [[ $got == $want" " ]] && pass "SMALL: $name: the server is asked for it" || fail "SMALL: $name: the server was asked for $got, not $want"
    else
        fail "SMALL: $name: no connection"; tail -5 "$LOG"
    fi
    swaymsg "[pid=$app] kill" > /dev/null 2>&1
    for i in $(seq 50); do kill -0 "$app" 2> /dev/null || break; sleep 0.2; done
    kill -0 "$app" 2> /dev/null && { fail "SMALL: $name: the app still runs"; kill "$app"; }
    has panicked && fail "SMALL: $name: a panic (see $LOG)"
}
if run SMALL; then
section SMALL
S=$W/SMALL
mkdir -p "$S/config" "$S/data"
smoke_trust_server "$S/config"
smoke_rdp "$S/small.rdp" "screen mode id:i:1" "desktopwidth:i:1920" "desktopheight:i:1080"
if smoke_outputs MAIN:720x480@0,0 OUT2:3840x2160@720,0 OUT3:1280x800@4560,0; then
    # Floating: a tiled window has the size sway gives it.
    swaymsg "for_window [app_id=\"$APP_ID\"] floating enable" > /dev/null
    swaymsg "focus output $OUT2" > /dev/null
    small_go() { :; }
    small "from a file" 1920x1080 --connect-untrusted "$S/small.rdp"
    # From the dialog on the third output: 90 % of that one, less the header bar.
    swaymsg "focus output $OUT3" > /dev/null
    small_go() {
        wait_wins 1 "^$OUT3\|" 20 "$APP_ID" || fail "SMALL: the dialog isn't on $OUT3: $(wins_out | tr '\n' ';')"
        sleep 1
        alt 49
    }
    # (The bar's height is libadwaita's own: 46 in 1.9, 47 in 1.5.)
    small "from the dialog on a 1280x800 output" "1152x67[34]" --connect-untrusted "$S/small.rdp" /edit
else
    fail "SMALL: the outputs"
fi
LOG=/dev/null
smoke_unplug OUT3
fi

# --- U16: the app's window with two monitors at mixed scales ------------------------------
# The app's helpers, as launcher-smoke.sh has them (a few lines repeated, to keep the
# scripts apart).
if run U16; then
section U16
U=$W/U16
mkdir -p "$U/config" "$U/data"
LOG=$U/app.log
: > "$LOG"
smoke_trust_server "$U/config"
in_case() { env XDG_CONFIG_HOME="$U/config" XDG_DATA_HOME="$U/data" GDK_BACKEND=wayland "$@"; }
app_titles() { wins_out | cut -d'|' -f2; }
wait_title() {
    local i
    for i in $(seq $(( $2 * 5 ))); do app_titles | grep -qE -- "$1" && return 0; sleep 0.2; done
    return 1
}
wait_line() {
    local i
    for i in $(seq $(( $2 * 5 ))); do grep -aqF -- "$1" "${3:-$LOG}" && return 0; sleep 0.2; done
    return 1
}
# bus_path ACTION: "NAME PATH" of the app's window that has that action.
bus_path() {
    local n p
    for n in $(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
            --method org.freedesktop.DBus.ListNames | grep -o "':[0-9.]*'" | tr -d "'"); do
        [ "$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
            --method org.freedesktop.DBus.GetConnectionUnixProcessID "$n" 2> /dev/null)" = "(uint32 $APP,)" ] || continue
        for p in $(seq 1 30); do
            gdbus call --session --dest "$n" --object-path "/io/github/hlalumiere/rustytsc/window/$p" \
                --method org.gtk.Actions.List 2> /dev/null | grep -q "'$1'" && { echo "$n /io/github/hlalumiere/rustytsc/window/$p"; return 0; }
        done
    done
    return 1
}
act() { gdbus call --session --dest "${1% *}" --object-path "${1#* }" --method org.gtk.Actions.Activate "$2" '@av []' '@a{sv} {}' > /dev/null; }
# state "NAME PATH" ACTION: the action's state (true or false).
state() {
    gdbus call --session --dest "${1% *}" --object-path "${1#* }" --method org.gtk.Actions.Describe "$2" | grep -o '\[<[a-z]*>\]' | tr -d '[]<>'
}
wait_state() {
    local i
    for i in $(seq 15); do [ "$(state "$1" "$2")" = "$3" ] && return 0; sleep 0.2; done
    return 1
}
# The session's windows (its pid's): "OUTPUT|NAME|FULLSCREEN|RECT|PID|FOCUSED|CON_ID".
session_wins() { wins_out | awk -F'|' -v p="$WPID" '$5 == p'; }
# last_click: the server's last button press since MARK, "X Y".
last_click() { since "$W/server.log" "$1" | grep -a "mouse event (flags:0x9000 " | tail -1 | sed 's/.*pos:\([0-9]*\),\([0-9]*\)).*/\1 \2/'; }
# near A B TOL: |A - B| <= TOL.
near() { [ -n "$1" ] && [ $(( $1 > $2 ? $1 - $2 : $2 - $1 )) -le "$3" ]; }
# click_server X Y: a click there; cx cy where the server got its press (empty with none
# within 5 s).
click_server() {
    local c
    c=$(mark "$W/server.log")
    click "$1" "$2"
    until_ok 5 eval '[ -n "$(last_click '"$c"')" ]'
    read -r cx cy <<< "$(last_click "$c")"
}

U16_OK=
smoke_outputs MAIN:2000x1250@0,0*1.25 OUT2:1600x1000@1600,0 && U16_OK=1 || fail "U16: the outputs"
# (Which one is primary, said before, as U29 keeps it: sway doesn't tell.)
mkdir -p "$U/config/rustytsc"
printf 'HEADLESS-1:1600x1000@0,0 %s:1600x1000@1600,0\t0\t-\n' "$OUT2" > "$U/config/rustytsc/monitors"
printf 'full address:s:%s\r\nusername:s:%s\r\nuse multimon:i:1\r\nselectedmonitors:s:0,1\r\nscreen mode id:i:1\r\nsmart sizing:i:1\r\n' \
    "$SAMPLE_HOST" "$SAMPLE_USER" > "$U/U16.rdp"
in_case timeout 20 "$BIN/rustytsc" --import="$U/U16.rdp" < /dev/null > "$U/import.log" 2>&1
grep -aq "1 connection added." "$U/import.log" && pass "U16: '1 connection added.'" || { fail "U16: the import:"; cat "$U/import.log"; U16_OK=; }
if [ -n "$U16_OK" ]; then
    hover 800 500
    m=$(mark "$W/server.log")
    # Smart sizing (Stretch): the layout stays as planned (the Sample has no Display
    # Control to take another). The account goes to the session on a pipe.
    env XDG_CONFIG_HOME="$U/config" XDG_DATA_HOME="$U/data" GDK_BACKEND=wayland RUSTYTSC_DEBUG=host,window,stats \
        setsid "$BIN/rustytsc" --new-instance --session-binary="$BIN/rustytsc-session" --session-output=inherit --connect=U16 \
        --credentials-fd=3 3< <(printf '%s\n%s\n' "$SAMPLE_USER" "$SAMPLE_PASSWORD") >> "$LOG" 2>&1 < /dev/null &
    APP=$!
    if wait_line "session 1: connected" 60 && wait_title '^U16 \(monitor 1 of 2\) - rustytsc$' 15; then
        pass "U16: one window, 'U16 (monitor 1 of 2) - rustytsc'"
        u16_wpid() { WPID=$(smoke_mine "^$BIN/rustytsc-session " | head -1); [ -n "$WPID" ]; }
        until_ok 5 u16_wpid || fail "U16: no session process of this run"
        want U16 "multi-monitor across 2 monitors"
        want U16 "connecting to 127.0.0.1 (3600x1250)"
        never U16 "asks for credentials"
        since "$W/server.log" "$m" | grep -aq "Client requested desktop: 3600x1250x" && pass "U16: the server is asked for 3600x1250 (2000x1250 and 1600x1000)" \
            || fail "U16: the server was asked for $(since "$W/server.log" "$m" | grep -a 'Client requested desktop' | sed 's/.*desktop: //')"
        [ -n "$WPID" ] && [ -z "$(session_wins)" ] && pass "U16: no window of the session's own" || fail "U16: the session's windows: $(session_wins | tr '\n' ';')"
        w=$(wins_out | grep '|U16 (monitor 1 of 2) - rustytsc|'); read -r wx wy ww wh <<< "$(field "$w" 4)"
        echo "  (the app's window: $wx $wy $ww $wh on $(field "$w" 1))"
        # The size the session gets: the area in device pixels at 1.25, not at GTK's
        # whole scale 2 (the bug fixed in 435ed80; GTK reports 2 for a moment first); the
        # area spans the window's width less the frame around it (EDGE px on each side
        # while the window isn't maximized: resize.rs's EDGE, under the resize grips).
        EDGE=4 ax=$(( wx + 4 )) aw=$(( ww - 8 ))
        u16_size() {
            size=$(grep -a "^host: Size { width: " "$LOG" | tail -1)
            read -r sw sh <<< "$(sed 's/.*width: \([0-9]*\), height: \([0-9]*\), scale: .*/\1 \2/' <<< "$size")"
            [[ $size == *"scale: 1.25 }" ]] && near "$sw" $(( aw * 5 / 4 )) 2
        }
        until_ok 10 u16_size && pass "U16: the session gets the area's device size at 1.25 ($size)" \
            || fail "U16: the size the session gets: '$size' (the area is $aw wide in a $ww-wide window: $(( aw * 5 / 4 )) at 1.25)"
        sh=${sh:-0}
        ym=$(( wy + wh - EDGE - sh * 4 / 5 / 2 ))
        # Clicks near both edges of the area land near both edges of monitor 1 (2000 wide).
        click_server $(( ax + aw - 6 )) $ym
        want_x=$(python3 -c "print(int(($aw - 6) * 1.25 * 2000 / ${sw:-1}))")
        near "${cx:-}" "$want_x" 3 && pass "U16: a click 6 px from the right edge lands at $cx (about $want_x) of monitor 1" \
            || fail "U16: the right-edge click landed at '${cx:-none}', not about $want_x"
        click_server $(( ax + 5 )) $ym
        want_x=$(python3 -c "print(int(5 * 1.25 * 2000 / ${sw:-1}))")
        near "${cx:-}" "$want_x" 3 && pass "U16: a click 5 px from the left edge lands at $cx (about $want_x)" \
            || fail "U16: the left-edge click landed at '${cx:-none}', not about $want_x"
        P=$(bus_path next-monitor) || fail "U16: the window's actions aren't on the bus"
        act "$P" next-monitor
        wait_title '^U16 \(monitor 2 of 2\) - rustytsc$' 5 && pass "U16: Next Monitor shows monitor 2 (the title says so)" \
            || fail "U16: after Next Monitor: $(app_titles | tr '\n' ';')"
        sleep 1
        click_server $(( ax + aw - 6 )) $ym
        want_x=$(python3 -c "print(2000 + int(($aw - 6) * 1.25 * 1600 / ${sw:-1}))")
        near "${cx:-}" "$want_x" 3 && pass "U16: on monitor 2, the right-edge click lands at $cx (about $want_x)" \
            || fail "U16: on monitor 2, the right-edge click landed at '${cx:-none}', not about $want_x"
        # The keys, pressed for real (the app forwards key codes; the session counts the
        # modifiers among them).
        k=$(mark "$W/server.log")
        timeout 10 "$W/vk" m0 s300 +29 m4 s100 +56 m12 s100 +104 -104 s100 -56 m4 s50 -29 m0 s300
        wait_title '^U16 \(monitor 1 of 2\) - rustytsc$' 5 && pass "U16: Ctrl+Alt+PgUp goes back to monitor 1" \
            || fail "U16: after Ctrl+Alt+PgUp: $(app_titles | tr '\n' ';')"
        # Statistics: the menu's action, its check mark (the state), the panel's lines.
        l=$(mark "$LOG")
        act "$P" statistics
        wait_state "$P" statistics true && pass "U16: ☰ › Statistics is checked" || fail "U16: Statistics' state: $(state "$P" statistics)"
        for _ in $(seq 25); do since "$LOG" "$l" | grep -aq "^stats: Window " && break; sleep 0.2; done
        since "$LOG" "$l" | grep -aqF "stats: Window     $sw×$sh device pixels in the rustytsc window, scale 1.25" \
            && pass "U16: the statistics show, the window ${sw}×$sh device pixels at 1.25" || fail "U16: the statistics' window line: $(since "$LOG" "$l" | grep -a '^stats: Window' | tail -1)"
        timeout 10 "$W/vk" m0 s300 +29 m4 s100 +56 m12 s100 +42 m13 s100 +88 -88 s100 -42 m12 s50 -56 m4 s50 -29 m0 s300
        wait_state "$P" statistics false && pass "U16: Ctrl+Alt+Shift+F12 hides them and unchecks the item" || fail "U16: after Ctrl+Alt+Shift+F12 the state is $(state "$P" statistics)"
        # A session writes its statistics at most every 5 s (overlay.rs, WINDOW): wait
        # longer than that.
        n1=$(grep -ac "^stats: Renderer" "$LOG"); sleep 6
        [ "$(grep -ac "^stats: Renderer" "$LOG")" = "$n1" ] && pass "U16: hidden, they stop" || fail "U16: the statistics go on after hiding"
        for code in 0049 0058; do
            since "$W/server.log" "$k" | grep -aq "code:0x$code" && fail "U16: the key 0x$code reached the server" || pass "U16: 0x$code stayed local"
        done
        act "$P" statistics
        wait_state "$P" statistics true && pass "U16: Statistics again checks it" || fail "U16: Statistics' state: $(state "$P" statistics)"
        # Full screen: the session's own windows, one per output, each its own scale.
        if gpu_only "U16's full screen"; then
            l=$(mark "$LOG")
            act "$P" fullscreen
            n=
            for _ in $(seq 75); do
                [ "$(session_wins | awk -F'|' '$3 == 1' | wc -l)" = 2 ] && { n=2; break; }
                sleep 0.2
            done
            if [ -n "$n" ] && [ -n "$(session_wins | awk -F'|' '$1 == "HEADLESS-1"')" ] && [ -n "$(session_wins | awk -F'|' -v o="$OUT2" '$1 == o')" ]; then
                pass "U16: ☰ › Full Screen covers both outputs"
            else
                fail "U16: full screen: $(session_wins | tr '\n' ';')"
            fi
            sleep 2
            hover 1590 990
            wait_server "mouse event (flags:0x0800 pos:1987,1237)" "$m" && pass "U16: in full screen, 1590,990 at 125 % is 1987,1237" \
                || fail "U16: in full screen, no 'pos:1987,1237' ($(since "$W/server.log" "$m" | grep -a 'mouse event' | tail -2 | tr '\n' ';'))"
            hover 3190 990
            wait_server "mouse event (flags:0x0800 pos:3590,990)" "$m" && pass "U16: and 1590,990 on the second output is 3590,990" \
                || fail "U16: in full screen, no 'pos:3590,990' ($(since "$W/server.log" "$m" | grep -a 'mouse event' | tail -1))"
            until_ok 5 log_has "$l" "pointer: into the monitor window (1600x1000 logical, scale 1.00, fullscreen true) showing Some(Rect { x: 2000, y: 0, width: 1600, height: 1000 }) of 3600x1250" \
                && pass "U16: the second output's window shows monitor 2 at scale 1" || fail "U16: the trace: $(since "$LOG" "$l" | grep -a 'pointer: into' | tail -1)"
            for _ in $(seq 25); do since "$LOG" "$l" | grep -aq "^stats: Window     1600×1000 at scale 1.25, fullscreen" && break; sleep 0.2; done
            # (The app's window, and its menu's check mark, are hidden meanwhile.)
            since "$LOG" "$l" | grep -aq "^stats: Window     1600×1000 at scale 1.25, fullscreen" \
                && pass "U16: the statistics kept in full screen (1600×1000 at 1.25)" || fail "U16: the statistics in full screen: $(since "$LOG" "$l" | grep -a '^stats: Window' | tail -1)"
            timeout 10 "$W/vk" m0 s300 +29 m4 s100 +56 m12 s100 +28 -28 s100 -56 m4 s50 -29 m0 s300
            # The app's window back, and the session's own gone (it drops them after
            # telling the app).
            u16_back() { app_titles | grep -qE '^U16 \(monitor [12] of 2\) - rustytsc$' && [ -n "$WPID" ] && [ -z "$(session_wins)" ]; }
            if until_ok 10 u16_back; then
                pass "U16: Ctrl+Alt+Enter goes back to the app's window ($(app_titles | grep '^U16'))"
                wait_state "$P" statistics true && pass "U16: the statistics still checked" || fail "U16: back in the window, Statistics is $(state "$P" statistics)"
            else
                fail "U16: back from full screen: $(wins_out | tr '\n' ';')"
            fi
        fi
        swaymsg "[pid=$APP] kill" > /dev/null 2>&1
        wait_line "session 1: exited" 15 && pass "U16: closing the window ends the session" || fail "U16: the session didn't end"
        for _ in $(seq 50); do kill -0 "$APP" 2> /dev/null || break; sleep 0.2; done
        kill -0 "$APP" 2> /dev/null && { fail "U16: the app still runs"; kill "$APP"; } || pass "U16: the app ended"
    else
        fail "U16: no connection in its window ($(app_titles | tr '\n' ';'))"; tail -5 "$LOG"
    fi
    has panicked && fail "U16: a panic (see $LOG)"
fi
fi
smoke_one_output

if [ "$KEEP" = --keep ]; then
    # Left running on purpose: not stopped at the exit either.
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY, the server on $SAMPLE_HOST; logs and pictures in $W"
else
    stop
fi
kill "$WATCHDOG" 2> /dev/null
echo "took ${SECONDS} s"
[ $FAILED = 0 ] && echo "all passed (logs and pictures in $W)" || echo "some failed (logs and pictures in $W)"
exit $FAILED
