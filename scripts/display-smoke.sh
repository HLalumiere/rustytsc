#!/usr/bin/env bash
# Smoke test for the display and the pointer, without a remote computer: rustytsc-session
# and the launcher against rt-server, our own test server on this machine
# (tests/smoke/rt-server.sh), started with --display-grid: it draws a pattern of known
# pixels at the desktop's size, follows the client's monitor layouts (Display Control)
# with a desktop resize, and sends pointer shapes on command, on the main channel and on
# the mouse cursor channel (tests/testserver/rt-display.c). Checked from the session's log
# (--debug=cursor), the server's log, sway's window tree, and pictures of the output with
# the pointer in them (grim -c; tests/smoke/grid.py finds the pattern and compares it
# pixel by pixel, pix.py the pointer's colours). These are the live cases
# (tests/live/cases.toml) it stands in for, in part:
#   B2   a window resized (floating; tiled, as maximized, and back): the server gets the
#        window's size as a layout and resizes, and the picture is the desktop 1:1, edge to
#        edge, within 2 s of the change, each time. The controls: with the server holding
#        its size ("disp hold on"), the same check sees the picture stretched; with dynamic
#        resolution off, the server sees Display Control refused and sends nothing on it;
#   C6   two outputs, one taken away and another made (sway's disable and create_output): the
#        session's "monitors changed:", the server's new layout and resize, each output
#        1:1; with two of three outputs chosen, one going leaves the other alone, not the
#        third (needs the GPU path: one window per output);
#   E7   the mouse cursor channel: opened, version 1 confirmed; its shapes and the main
#        channel's reach the local pointer (the session's lines, and the shape's pixels at
#        the pointer), follow it, and the default arrow comes back (the same pixels as at
#        first). The control: with the channel left out (RUSTYTSC_MOUSE_CURSOR_CHANNEL=0)
#        the server sees it isn't open;
#   D7   the server hides the pointer (the null system pointer, a fully transparent
#        shape, a 1-bpp one): nothing at the pointer, no black square; hidden until the
#        pointer moves ("cursor idle", as a video player does), the shape comes back where
#        it moved;
#   U14  in the manager's tab: the desktop at the tab's size, sharp; resizing the manager
#        stretches the picture (while the server keeps its size), then the desktop takes
#        the size, sharp; shapes follow the pointer and change; a hidden pointer goes and
#        comes back on motion;
#   U14S the same tab on a scaled output, at 200 % and then at 125 %: the desktop at the
#        tab's size in device pixels, 1:1, and the server's 32x32 shape as large on the
#        output as in the desktop, 32 device pixels (docs/archive/REVIEW-2026-12-26.md, 42: twice
#        that at 200 %); the picture is sharp at both, and the server is told the scale.
#        GTK before 4.16 can only make it soft, not the wrong size: the
#        GTK in use is printed (CI's Ubuntu 24.04 has 4.14);
#   B9   a session's own window on an output at 125 %: the server is told so as it connects,
#        and the new scale when the output changes to 200 %; the file's own scale wins;
#   U15  in its own window (--connect): the desktop fills it, sharp; resizing stretches,
#        then the desktop takes the size, sharp.
# What stays live: real Windows shapes (I-beam, resize arrows, hand, busy) and their
# looks, a real video's pointer, a desktop's own display settings for hotplug, dragging an
# edge by hand, and how smooth it all feels.
#
# Usage: scripts/display-smoke.sh [--keep]
#   CASES="B2 E7" runs only those. It runs itself inside tests/smoke/headless-env.sh (a
#   throwaway keyring for the launcher's connections directory). Build first:
#   scripts/cargo.sh build -p rustytsc-session -p rustytsc; rt-server builds itself
#   (scripts/test-server.sh --build-rt-server). Logs and pictures in /tmp/rt-display
#   (SMOKE_DIR), the server on 127.0.0.1:33895 (RT_PORT). C6 needs the GPU path (EGL);
#   without it C6 is skipped, unless SMOKE_REQUIRE_GPU is set (CI sets it), where it fails.
#   Interrupted (INT, TERM, a hangup), past 8 minutes, or ended early by an error, it
#   stops the app, the sessions, the server and sway; killed outright (KILL), the server
#   still ends a minute after the watchdog would have fired. Every session's log is checked
#   for FreeRDP's [ERROR] lines too (none in a good run), and at the end rt-server's CPU
#   time over the run (it waits between events: a small share).
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# Inside the headless environment; --keep keeps it too (its bus, folders and sway).
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-display}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
RT_PORT=${RT_PORT:-33895}
source "$ROOT/tests/smoke/rt-server.sh"
PIX="python3 $ROOT/tests/smoke/pix.py"
GRID="python3 $ROOT/tests/smoke/grid.py"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
skip() { echo "SKIP: $*"; }
# want ID: the case is to run (all of them without CASES).
want() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }
# required WHAT WHY: a SKIP, or a FAIL where SMOKE_REQUIRE_GPU says the machine has it.
required() {
    if [ -n "${SMOKE_REQUIRE_GPU:-}" ]; then fail "$1: $2, where SMOKE_REQUIRE_GPU requires it"; else skip "$1 ($2)"; fi
}

for b in rustytsc-session rustytsc; do
    [ -x "$BIN/$b" ] || { echo "$BIN/$b is missing: scripts/cargo.sh build -p rustytsc-session -p rustytsc"; exit 2; }
done
for tool in swaymsg python3 openssl gcc stdbuf grim; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

# Only this run's app, sessions and helpers (see smoke_kill), the server and sway. Once:
# the signal traps run it, then the exit trap again.
stop() {
    # Once, and whole: a signal (a second Ctrl+C, the watchdog) can't cut it short, and
    # the watchdog goes first, so it can't report a stop that a normal end is making.
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "^$BIN/rustytsc "
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "^$BIN/rustytsc( |-session )"
    smoke_kill TERM "^(timeout [0-9]+ )?$W/v[kp] "
    rt_stop_server
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the app, the sessions, the server and sway"; stop; exit 130' INT TERM HUP
# Any other end too (an error under set -u, an early exit): nothing outlives the run.
trap stop EXIT

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
rt_build_server || exit 2
smoke_build_helpers || exit 2
# No borders: a floating window's content is its whole rect.
smoke_start_sway <<< 'default_floating_border none' || { stop; exit 2; }
source "$ROOT/tests/smoke/outputs.sh"
smoke_box
SECS=480
RT_LIFETIME=$(( SECS + 60 ))
[ "$KEEP" = --keep ] && RT_LIFETIME=3600
rt_start_server --display-grid || { stop; exit 2; }
SRV_T0=$(date +%s)
smoke_watchdog "$SECS"

# What draws: one window per output (C6) needs the GPU path.
"$BIN/rustytsc-session" --capabilities < /dev/null > "$W/capabilities.txt" 2>&1
echo "renderer: $(grep -a 'capability gpu' "$W/capabilities.txt")"
GPU=
grep -aq "capability gpu: yes" "$W/capabilities.txt" && GPU=1

# --- Helpers -----------------------------------------------------------------------------

now_ms() { echo $(( $(date +%s%N) / 1000000 )); }
mark() { wc -l < "$1"; }
since() { tail -n +"$(( $2 + 1 ))" "$1"; }
# The server's lines since the case's session started; those of its connection (CONN).
srv() { since "$W/rt-server.log" "$SERVER_MARK"; }
mine() { srv | grep -a "^rt-server: connection $CONN: " | sed "s/^rt-server: connection $CONN: //"; }
# srv_wait ERE SECS: one of the connection's lines matches (grep -E).
srv_wait() {
    local i
    for i in $(seq $(( $2 * 10 ))); do mine | grep -aqE -- "$1" && return 0; sleep 0.1; done
    mine | grep -aqE -- "$1"
}
# The case's log (the session's, or the app's with its sessions').
has() { grep -aqF -- "$1" "$LOG"; }
# log_wait MARK ERE SECS: a line of the log after MARK matches.
log_wait() {
    local i
    for i in $(seq $(( $3 * 10 ))); do since "$LOG" "$1" | grep -aqE -- "$2" && return 0; sleep 0.1; done
    return 1
}
# The desktop's size at the server now (its connection's last word on it), WxH.
desk() { mine | grep -aoE 'desktop=[0-9]+x[0-9]+ |resized to [0-9]+x[0-9]+$|already [0-9]+x[0-9]+$' | tail -1 | grep -oE '[0-9]+x[0-9]+'; }
# cmd LINE ANSWER: a command for the case's connection only, and its answer (grep -E,
# after "connection N: ").
cmd() { rt_command "@$CONN $1" "^rt-server: connection $CONN: $2" > /dev/null || { fail "$CASE: no answer to '$1'"; return 1; }; }

# The windows, "OUTPUT|NAME|FULLSCREEN|X Y W H|PID|FOCUSED|CON_ID" (outputs.sh): the
# content rect of the first whose title matches WIN.
win_rect() { wins_out | T=$WIN awk -F'|' '$2 ~ ENVIRON["T"] { print $4; exit }'; }

# session ID [RDP LINE...]: a session on rt-server with --debug=cursor, the account on
# descriptor 9, in the background (SESSION_ENV: variables for it). Sets SPID, LOG, CASE,
# SERVER_MARK, and WIN (its window's title).
session() {
    CASE=$1
    LOG=$W/$1.log
    shift
    CONN=
    rt_rdp "$W/$CASE.rdp" "$@"
    SERVER_MARK=$(mark "$W/rt-server.log")
    WIN_T0=
    WIN='^127\.0\.0\.1 - Remote Desktop Connection$'
    env ${SESSION_ENV:-} "$BIN/rustytsc-session" "$W/$CASE.rdp" --trust-file --cert-fingerprint="$RT_FP" --debug=cursor \
        --credentials-fd=9 9< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") < /dev/null > "$LOG" 2>&1 &
    SPID=$!
}
# stop_session: a case's session that didn't come up, ended (one that signs in late would
# stand beside the next case's window). Its case has failed already.
stop_session() { smoke_end "$SPID"; CONN=; }
# connected [WINDOWS]: the session signs in (40 s at most) and shows its windows (1); the
# server names its connection (CONN), and has the first layout answered (a session on
# several monitors sends none at first: its layout is the one it connected with). One
# that doesn't is stopped.
connected() { came_up "$@" || { stop_session; return 1; }; }
came_up() {
    if ! rt_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 40 || ! has "signed in to the remote computer"; then
        fail "$CASE: no sign-in"; tail -5 "$LOG"; return 1
    fi
    wait_wins "${1:-1}" . 10 "$APP_ID" || { fail "$CASE: windows: $(wins_out "$APP_ID" | tr '\n' ';')"; return 1; }
    named || return 1
    if [ "${1:-1}" = 1 ]; then settled; else sleep 2; fi
}
# named: CONN, the connection the case's session made.
named() {
    CONN=$(srv | grep -aoE '^rt-server: connection [0-9]+: from ' | tail -1 | grep -oE '[0-9]+')
    [ -n "$CONN" ] || { fail "$CASE: no connection at the server"; return 1; }
}
# settled: Display Control open (the client opened it, the server sent its capabilities),
# and the client's first layout answered, if it sends one (3 s): it needn't when the
# desktop it connected with is already its size (a tab, at times). A layout it needed and
# didn't send shows in the pictures: the desktop isn't its size.
settled() {
    srv_wait "^display control: (open, |the client didn't)" 10 && srv_wait "^display control: open, capabilities sent$" 0 \
        || { fail "$CASE: Display Control didn't open: $(mine | grep -a 'display control' | tr '\n' ';')"; return 1; }
    srv_wait "^(resized to|already) [0-9]+x[0-9]+$" 3
    sleep 1
}
# end_session: its windows closed as their close button does; it ends (10 s), the server
# sees the connection end.
end_session() {
    local i
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
    for i in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
    if kill -0 "$SPID" 2> /dev/null; then
        fail "$CASE: still running 10 s after its window closed"
        smoke_kill TERM "^$BIN/rustytsc-session "; sleep 1; smoke_kill KILL "^$BIN/rustytsc-session "
    fi
    wait "$SPID" 2> /dev/null
    srv_wait "^ended " 10 || fail "$CASE: the server didn't see the connection end"
    has panicked && fail "$CASE: a panic ($(grep -a -m1 panicked "$LOG"))"
    no_errors
}
# no_errors: no FreeRDP [ERROR] line in the case's log (a channel used before the client
# opened it, a PDU it couldn't read).
no_errors() {
    grep -aq '\[ERROR\]' "$LOG" && fail "$CASE: an error in its log: $(grep -a -m2 '\[ERROR\]' "$LOG" | tr '\n' ';')"
    return 0
}

# win_cmd ACTION: a sway command for the case's window (WIN), then until the server
# answers the layout it brings (resized, already, held), 5 s at most. Sets TOOK (ms) and
# GOT (the connection's lines since, ";"-separated).
win_cmd() {
    local m t0 i
    m=$(mark "$W/rt-server.log")
    t0=$(now_ms)
    WIN_T0=$t0
    shoot
    swaymsg "[title=\"$WIN\"] $1" > /dev/null
    for i in $(seq 100); do
        since "$W/rt-server.log" "$m" | grep -aqE "^rt-server: connection $CONN: (resized to|already|held: not resized|not resized|resizing)" && break
        sleep 0.05
    done
    TOOK=$(( $(now_ms) - t0 ))
    GOT=$(since "$W/rt-server.log" "$m" | grep -a "^rt-server: connection $CONN: " | sed "s/^rt-server: connection $CONN: //" | tr '\n' ';')
}
# followed WHAT [WxH]: after win_cmd, the server resized to WxH (else whatever the layout
# asked) within about a second (1.5 s).
followed() {
    local size=${2:-}
    [ -n "$size" ] || size=$(grep -oE 'layout 1 monitor\(s\): [0-9]+x[0-9]+' <<< "$GOT" | tail -1 | grep -oE '[0-9]+x[0-9]+$')
    if [[ ";$GOT" == *";resized to $size;"* ]] && [ -n "$size" ] && [ "$TOOK" -le 1500 ]; then
        pass "$WHAT: the server resized to $size, $TOOK ms after the window changed"
    else
        fail "$WHAT: after $TOOK ms, wanted 'resized to ${size:-?}', got: ${GOT:-nothing}"
        return 1
    fi
}

# look NAME [INSET]: a picture of the output (no pointer), the grid's frame found in it
# (BX BY BW BH; BOX), the desktop's size (D), and grid.py's verdict on the box as that
# desktop, 1:1 (GRID_OUT; status 0 when it is, 1 when not, 2 when there is no frame).
# INSET 1 leaves out the frame's left, right and bottom pixels, and the 8x8 squares of
# its bottom corners: the launcher's window draws its own 1-pixel outline and rounded
# corners over its content's edge. Every other pixel must be the desktop's. LOOK_T: the
# time (ms) the picture was taken.
look() {
    local inset=${2:-0} corner=0
    [ "$inset" -gt 0 ] && corner=8
    LOOK_T=$(now_ms)
    grim -t ppm "$W/$CASE-$1.ppm"
    BOX=$($GRID "$W/$CASE-$1.ppm" find 0 0 "$SWAY_W" "$SWAY_H")
    D=$(desk)
    if [ "$BOX" = none ] || [ -z "$D" ]; then GRID_OUT="no frame in the picture (box $BOX, desktop ${D:-?})"; return 2; fi
    read -r BX BY BW BH <<< "$BOX"
    # A frame cut by a redraw half done: none yet.
    if [ "$BW" -le 2 ] || [ "$BH" -le 2 ]; then GRID_OUT="no whole frame in the picture (box $BOX)"; return 2; fi
    GRID_OUT=$($GRID "$W/$CASE-$1.ppm" check $(( BX + inset )) "$BY" $(( BW - 2 * inset )) $(( BH - inset )) "${D%x*}" "${D#*x}" "$inset" 0 "$corner")
}
# placed MODE: the frame's box sits where the desktop goes. window: the window's content
# rect exactly; own: the window's width less the launcher's frame, down to that frame
# (under the header bar); tab: inside the window, at its right edge. Where it does, its
# margins in the window are kept (MARGINS: left top right bottom), for stretched. PAD=1:
# the picture is the parity pixel narrower than its place (an odd width), the black
# column at its right.
# EDGE: the frame a session window keeps around the picture, on its sides and bottom,
# while it isn't maximized (resize.rs's EDGE: the resize grips lie over it, not over the
# desktop).
EDGE=4
placed() {
    local x y w h ok pad=${PAD:-0}
    RECT=$(win_rect)
    read -r x y w h <<< "$RECT"
    case $1 in
        window) [ "$BOX" = "$x $y $(( w - pad )) $h" ] ;;
        own) [ "$BX" = $(( x + EDGE )) ] && [ $(( BW + pad + 2 * EDGE )) = "$w" ] && [ $(( BY + BH )) = $(( y + h - EDGE )) ] ;;
        tab) [ $(( BX + BW + pad )) = $(( x + w )) ] && [ "$BY" -ge "$y" ] && [ $(( BY + BH )) -le $(( y + h )) ] ;;
    esac
    ok=$?
    [ $ok = 0 ] && MARGINS="$(( BX - x )) $(( BY - y )) $(( x + w - BX - BW - pad )) $(( y + h - BY - BH ))"
    return $ok
}
# sharp WHAT NAME MODE [INSET]: the picture is the server's desktop, as big as the frame
# found, in its place (placed MODE), 1:1, within 3 s (the redraw after a resize lands in
# steps; the time it took is shown). After a window change (win_cmd), a second check: the
# sharp picture was there within SHARP_MS (2 s) of the change ("about a second"). A look
# takes up to a second or more on a slow machine (the picture is checked pixel by pixel),
# so its own time doesn't say when: the first of shoot's pictures that is the sharp one,
# byte for byte, does.
SHARP_MS=${SHARP_MS:-2000}
# shoot: a picture every 50 ms or so for 4 s, in the background, each named by the time it
# was done (ms); shoot_stop ends it. first_like FILE: the time of the first the same.
shoot() {
    shoot_stop
    rm -rf "$W/shots"; mkdir "$W/shots"
    ( end=$(( $(now_ms) + 4000 ))
      while [ "$(now_ms)" -lt $end ]; do
          grim -t ppm "$W/shots/part" && mv "$W/shots/part" "$W/shots/$(now_ms).ppm"
          sleep 0.05
      done ) 2> /dev/null &
    SHOOT=$!
}
shoot_stop() { [ -n "${SHOOT:-}" ] && { kill "$SHOOT"; wait "$SHOOT"; } 2> /dev/null; SHOOT=; }
first_like() {
    local f
    for f in "$W"/shots/*.ppm; do cmp -s "$f" "$1" && { basename "$f" .ppm; return 0; }; done
    return 1
}
sharp() {
    local rc t0 t1 since=${WIN_T0:-}
    WIN_T0=
    t0=$(now_ms)
    while :; do
        look "$2" "${4:-0}"; rc=$?
        [ $rc = 0 ] && [ "${BW}x${BH}" = "$D" ] && placed "$3" && break
        [ $(( $(now_ms) - t0 )) -ge 3000 ] && break
        sleep 0.25
    done
    t1=$LOOK_T
    if [ -n "$since" ]; then
        shoot_stop
        local first
        first=$(first_like "$W/$CASE-$2.ppm") && [ "$first" -lt "$t1" ] && t1=$first
        rm -rf "$W/shots"
    fi
    GRID_OUT+="; looked for $(( $(now_ms) - t0 )) ms"
    [ $rc = 2 ] && { fail "$1: $GRID_OUT"; return 1; }
    [ "${BW}x${BH}" = "$D" ] || { fail "$1: the picture is ${BW}x${BH} at $BX,$BY, the desktop $D"; return 1; }
    placed "$3" || { fail "$1: the picture at $BOX, the window's content at $RECT"; return 1; }
    [ $rc = 0 ] && pass "$1: the $D desktop, 1:1 ($GRID_OUT)" || { fail "$1: not 1:1: $GRID_OUT"; return 1; }
    [ -n "$since" ] || return 0
    if [ $(( t1 - since )) -le "$SHARP_MS" ]; then
        pass "$1: sharp $(( t1 - since )) ms after the window changed"
    else
        fail "$1: sharp only $(( t1 - since )) ms after the window changed (over $SHARP_MS)"; return 1
    fi
}
# stretched WHAT NAME [INSET]: the control, after a resize the server doesn't follow: the
# place the desktop goes (the window's content rect, less the margins sharp found
# earlier) is filled with the picture (mostly the desktop's grey: not the window's own
# background), and isn't the server's desktop 1:1 (that sharp can fail). Its frame may
# be lost in the scaling, so it isn't looked for.
stretched() {
    local x y w h l t r b ax ay aw ah fill
    grim -t ppm "$W/$CASE-$2.ppm"
    D=$(desk)
    read -r x y w h <<< "$(win_rect)"
    read -r l t r b <<< "${MARGINS:-0 0 0 0}"
    ax=$(( x + l )) ay=$(( y + t )) aw=$(( w - l - r )) ah=$(( h - t - b ))
    fill=$($PIX "$W/$CASE-$2.ppm" near $ax $ay $(( ax + aw )) $(( ay + ah )) 160 160 160 30 0.8) \
        || { fail "$1: the ${aw}x${ah} place at $ax,$ay isn't filled with the picture: $fill"; return 1; }
    # Compared as far as the desktop goes (a place larger than the desktop: its top left
    # part, which a desktop shown 1:1 in a corner of it would pass).
    local i=${3:-0} cw ch
    cw=$(( aw < ${D%x*} ? aw : ${D%x*} )) ch=$(( ah < ${D#*x} ? ah : ${D#*x} ))
    GRID_OUT=$($GRID "$W/$CASE-$2.ppm" check $(( ax + i )) "$ay" $(( cw - 2 * i )) $(( ch - i )) "${D%x*}" "${D#*x}" "$i" 0)
    if [ $? = 1 ] && [ "${aw}x${ah}" != "$D" ]; then
        pass "$1: the $D desktop stretched over ${aw}x${ah} ($fill), and the 1:1 check sees it ($GRID_OUT)"
    else
        fail "$1: wanted the $D desktop stretched over ${aw}x${ah}: $GRID_OUT"
    fi
}
# odd WHAT NAME MODE [INSET]: an odd width: the desktop is a pixel narrower (an even width,
# as MS-RDPEDISP wants), shown 1:1 from the left with a black column at the right, not
# stretched by that pixel (issue #28). ODD_W: the place's width (the picture's, plus one).
odd() {
    local rc t0 col
    WIN_T0=
    t0=$(now_ms)
    while :; do
        look "$2" "${4:-0}"; rc=$?
        [ $rc = 0 ] && [ "${BW}x${BH}" = "$D" ] && PAD=1 placed "$3" && break
        [ $(( $(now_ms) - t0 )) -ge 3000 ] && break
        sleep 0.25
    done
    ODD_W=$(( BW + 1 ))
    [ $rc = 2 ] && { fail "$1: $GRID_OUT"; return 1; }
    if [ "$(( BW - 1 ))x$BH" = "$D" ] && placed "$3"; then
        fail "$1: the $D desktop stretched over ${BW}x${BH}, not 1:1 with a black column"
        return 1
    fi
    PAD=1 placed "$3" || { fail "$1: the picture at $BOX, the window's content at $RECT (wanted one pixel narrower)"; return 1; }
    [ $rc = 0 ] && [ "${BW}x${BH}" = "$D" ] || { fail "$1: a ${BW}x${BH} picture for the $D desktop: $GRID_OUT"; return 1; }
    # The column at its right, but for the launcher's rounded bottom corner.
    col=$($PIX "$W/$CASE-$2.ppm" near $(( BX + BW )) "$BY" $(( BX + BW + 1 )) $(( BY + BH - 8 )) 0 0 0 15 0.99) \
        && pass "$1: the $D desktop, 1:1, and a black column at its right ($GRID_OUT; $col)" \
        || fail "$1: the $D desktop 1:1, but the column at its right isn't black: $col"
}

# A pointer that stays (vp waiting): sway hides the pointer when no pointer device is
# left, so a vp run per move would leave nothing at the pointer to picture. point X Y:
# the pointer there (output pixels), then a moment for the shape to land.
keep_pointer() {
    timeout 1800 "$W/vp" "$SWAY_W" "$SWAY_H" s1790000 > /dev/null 2>&1 < /dev/null &
    KEEP_VP=$!
    sleep 0.3
}
drop_pointer() { [ -n "${KEEP_VP:-}" ] && kill "$KEEP_VP" 2> /dev/null; KEEP_VP=; }
point() {
    PX=$1 PY=$2
    timeout 10 "$W/vp" "$SWAY_W" "$SWAY_H" "$1" "$2" 272 0
    sleep 0.5
}
# cursor_cmd LINE ANSWER LOG_ERE: a command for the connection, then the line it brings
# in the case's log (the session's --debug=cursor), 5 s at most.
cursor_cmd() {
    local m
    m=$(mark "$LOG")
    cmd "$1" "$2" || return 1
    log_wait "$m" "$3" 5 || { fail "$CASE: '$1': no /$3/ in the log"; return 1; }
    sleep 0.6
}
# at_pointer WHAT NAME R G B: the shape's 32x32 pixels at the pointer (its hotspot at its
# top left corner) are that colour (90 %), in a picture with the pointer (grim -c).
at_pointer() {
    local out
    grim -c -t ppm "$W/$CASE-$2.ppm"
    out=$($PIX "$W/$CASE-$2.ppm" near "$PX" "$PY" $(( PX + 32 )) $(( PY + 32 )) "$3" "$4" "$5" 12 0.9) \
        && pass "$1 ($out)" || fail "$1: $out"
}
# around NAME: grid.py on 56x56 pixels around the pointer, with the pointer drawn: status 0
# when they are exactly the desktop (nothing drawn there), 1 when something is. Needs BX
# BY D from a look.
around() {
    grim -c -t ppm "$W/$CASE-$1.ppm"
    AROUND=$($GRID "$W/$CASE-$1.ppm" check $(( PX - 8 )) $(( PY - 8 )) 56 56 "${D%x*}" "${D#*x}" $(( PX - 8 - BX )) $(( PY - 8 - BY )))
}
# hidden WHAT NAME: nothing at the pointer (not one pixel off), no black square.
hidden() {
    local black
    if around "$2" && [[ $AROUND != *"first at"* ]]; then
        black=$($PIX "$W/$CASE-$2.ppm" black $(( PX - 8 )) $(( PY - 8 )) $(( PX + 48 )) $(( PY + 48 )) 0) \
            && pass "$1: nothing drawn at the pointer, no black ($AROUND; $black)" || fail "$1: black at the pointer: $black"
    else
        fail "$1: something at the pointer: $AROUND"
    fi
}
# arrow WHAT NAME [REF]: the control for hidden: something is drawn at the pointer (the
# local arrow), and the check around it sees it. REF: a picture NAME taken by arrow
# before, with the pointer at REF_X REF_Y (kept by arrow as ARROW_REF ARROW_X ARROW_Y,
# at the same place in the grid's 100-pixel pattern): the 56x56 pixels around the pointer
# are the same as there, pixel for pixel (the local arrow, not a shape of the server's).
arrow() {
    local same
    if around "$2"; then fail "$1: nothing at the pointer ($AROUND)"; return 1; fi
    if [ -z "${3:-}" ]; then
        ARROW_REF=$2 ARROW_X=$PX ARROW_Y=$PY
        pass "$1: a pointer drawn there, seen ($AROUND)"; return 0
    fi
    same=$($GRID "$W/$CASE-$2.ppm" same $(( PX - 8 )) $(( PY - 8 )) "$W/$CASE-$3.ppm" $(( ARROW_X - 8 )) $(( ARROW_Y - 8 )) 56 56) \
        && pass "$1: the local arrow, as at first ($same)" || fail "$1: not the arrow seen at first: $same"
}

# The launcher's cases: their own folders (the certificate trusted), the app with its
# sessions' output in its log, RUSTYTSC_DEBUG=cursor for those sessions.
case_dirs() {
    CASE=$1
    mkdir -p "$W/$1/config/freerdp/server" "$W/$1/data"
    cp "$W/rt.crt" "$W/$1/config/freerdp/server/127.0.0.1_$RT_PORT.pem"
    LOG=$W/$1/app.log
    : > "$LOG"
    printf 'full address:s:%s\r\nusername:s:%s\r\nscreen mode id:i:1\r\n' "$RT_HOST" "$RT_USER" > "$W/$1/$1.rdp"
    [ $# -gt 1 ] && printf '%s\r\n' "${@:2}" >> "$W/$1/$1.rdp"
    env XDG_CONFIG_HOME="$W/$1/config" XDG_DATA_HOME="$W/$1/data" timeout 20 "$BIN/rustytsc" --import="$W/$1/$1.rdp" < /dev/null > "$W/$1/import.log" 2>&1
    grep -aq "1 connection added." "$W/$1/import.log" || { fail "$1: the import:"; cat "$W/$1/import.log"; return 1; }
}
start_app() {
    CONN= WIN_T0=
    SERVER_MARK=$(mark "$W/rt-server.log")
    env XDG_CONFIG_HOME="$W/$CASE/config" XDG_DATA_HOME="$W/$CASE/data" GDK_BACKEND=wayland RUSTYTSC_DEBUG=cursor \
        setsid "$BIN/rustytsc" --new-instance --session-binary="$BIN/rustytsc-session" --session-output=inherit "$@" \
        --credentials-fd=3 3< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") >> "$LOG" 2>&1 < /dev/null &
    APP=$!
}
wait_line() {
    local i
    for i in $(seq $(( $2 * 5 ))); do grep -aqF -- "$1" "$LOG" && return 0; sleep 0.2; done
    return 1
}
# app_connected: the app's session 1 connects, and the server answers its first layout.
app_connected() {
    wait_line "session 1: connected" 40 || { fail "$CASE: no connection"; tail -5 "$LOG"; return 1; }
    named && settled
}
# shares ID LINE WHAT: the app's log has LINE; a skip where the driver can't share the
# session's pictures (dmabufs), and everything went through shared memory.
shares() {
    if grep -aqF "$2" "$LOG"; then pass "$1: $3"
    elif grep -aqF "host: the app draws from our own buffers" "$LOG"; then fail "$1: $3 (no \"$2\")"
    else skip "$1: $3 (this driver doesn't share pictures)"; fi
}
# stop_app: the app and its sessions go (closing the manager with a tab open asks first:
# signalled instead); the server sees the connection end.
stop_app() {
    smoke_kill TERM "^$BIN/rustytsc " && sleep 1
    smoke_kill TERM "^$BIN/rustytsc-session " && sleep 1
    smoke_kill KILL "^$BIN/rustytsc( |-session )"
    wait "$APP" 2> /dev/null
    [ -n "${CONN:-}" ] && { srv_wait "^ended " 10 || fail "$CASE: the server didn't see the connection end"; }
    grep -aq panicked "$LOG" && fail "$CASE: a panic ($(grep -a -m1 panicked "$LOG"))"
    no_errors
}
# a_shape: a new shape's line in the session's log.
SHAPE32='^cursor: [0-9.]+ s: new [0-9]+: sent 32x32, 32 bpp, masks 4096 \+ 128 bytes; .* other 1024, partial 0$'

# --- B2: dynamic resolution follows the window ---------------------------------------------
if want B2; then
    session B2 "screen mode id:i:1"
    if connected; then
        # Tiled at first: the whole output.
        sharp "B2: tiled, the whole output" start window
        n=0
        for size in "1200 800" "1000 700" "1400 900"; do
            n=$(( n + 1 ))
            WHAT="B2: floating at ${size/ /x}"
            win_cmd "floating enable, resize set $size"
            followed "$WHAT" "${size/ /x}" && sharp "$WHAT" "float$n" window
        done
        WHAT="B2: tiled again (as maximized)"
        win_cmd "floating disable"
        followed "$WHAT" 1600x1000 && sharp "$WHAT" tiled window
        # Floating again: sway gives it back its own size (1280x800, the size it asked for).
        WHAT="B2: floating again (restored)"
        win_cmd "floating enable"
        followed "$WHAT" && sharp "$WHAT" restored window
        # The control: the server keeps its size; the client still sends the layout, and
        # the same check sees the picture stretched to the window.
        if cmd "disp hold on" "disp hold on$"; then
            WHAT="B2 (control): the server holding its size"
            win_cmd "resize set 1100 750"
            [[ ";$GOT" == *";layout 1 monitor(s): 1100x750 at 0,0 primary;held: not resized;"* ]] \
                && pass "$WHAT: the layout came ($TOOK ms), not followed" || fail "$WHAT: got ${GOT:-nothing}"
            sleep 1
            stretched "$WHAT" held
            cmd "disp hold off" "disp hold off$"
        fi
        WHAT="B2: followed again"
        win_cmd "resize set 1300 850"
        followed "$WHAT" 1300x850 && sharp "$WHAT" again window
        WHAT="B2: an odd width (1001 px)"
        win_cmd "resize set 1001 701"
        followed "$WHAT" 1000x701 && odd "$WHAT" odd window
        end_session
    fi
    # The control: dynamic resolution off, the client doesn't open Display Control; the
    # server sees that and sends nothing on it (the client would log an error), and a
    # resize brings no layout.
    session B2b "screen mode id:i:1" "dynamic resolution:i:0"
    if rt_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 40 && has "signed in to the remote computer" \
        && wait_wins 1 . 10 "$APP_ID" && named; then
        srv_wait "^display control: (open, |the client didn't)" 10
        mine | grep -aqx "display control: the client didn't open it" \
            && pass "B2b (control): dynamic resolution off: the server sees Display Control refused" \
            || fail "B2b (control): $(mine | grep -a 'display control' | tr '\n' ';')"
        WHAT="B2b (control): a resize"
        win_cmd "floating enable, resize set 1100 750"
        [[ "$GOT" != *"layout "* ]] && pass "$WHAT brings no layout" || fail "$WHAT: got $GOT"
        WIN_T0=
        end_session
    else
        fail "B2b (control): no session"; tail -3 "$LOG"
        stop_session
    fi
fi

# --- E7: cursor shapes, and the mouse cursor channel ------------------------------------
if want E7; then
    ARROW_REF=
    session E7 "screen mode id:i:1"
    if connected; then
        srv_wait "^mouse cursor channel: version 1 confirmed$" 5 \
            && pass "E7: the server confirmed version 1 ($(mine | grep -a 'advertises'))" || fail "E7: the channel: $(mine | grep -a 'mouse cursor' | tr '\n' ';')"
        has "mouse cursor channel: open, asking for version 1" && pass "E7: 'mouse cursor channel: open'" || fail "E7: no 'mouse cursor channel: open'"
        has "mouse cursor channel: the server confirmed version 1" && pass "E7: the session took the confirmation" || fail "E7: no 'the server confirmed version 1'"
    fi
    # The pointer's checks need the grid's place (BX BY D).
    if [ -n "${CONN:-}" ] && kill -0 "$SPID" 2> /dev/null && sharp "E7: the desktop, before the pointer" start window; then
        keep_pointer
        point $(( BX + 130 )) $(( BY + 130 ))
        arrow "E7 (control): the local arrow at first" arrow
        cursor_cmd "cursor new" "cursor new sent" "$SHAPE32" && at_pointer "E7: a 32-bpp shape at the pointer" new 255 0 255
        cursor_cmd "cursor color" "cursor color sent" '^cursor: [0-9.]+ s: new [0-9]+: sent 32x32, 24 bpp, .* other 1024, partial 0$' \
            && at_pointer "E7: a 24-bpp shape (Color Pointer) at the pointer" color 0 255 0
        cursor_cmd "cursor cached 0" "cursor cached 0 sent" '^cursor: [0-9.]+ s: show [0-9]+, shown$' && at_pointer "E7: a cached shape again" cached 255 0 255
        m=$(mark "$LOG")
        if cursor_cmd "cursor channel new" "cursor channel new sent" "$SHAPE32"; then
            log_wait "$m" "^mouse cursor channel: pointer updates arrive on it$" 1 && pass "E7: the shape came on the mouse cursor channel" || fail "E7: no 'pointer updates arrive on it'"
            at_pointer "E7: the channel's shape at the pointer" channel 255 255 0
        fi
        point $(( BX + 330 )) $(( BY + 330 ))
        at_pointer "E7: the shape follows the pointer" moved 255 255 0
        cursor_cmd "cursor channel default" "cursor channel default sent" "^cursor: [0-9.]+ s: the server's default pointer \(the local arrow\)$" \
            && arrow "E7: the default arrow again" default "${ARROW_REF:-none}"
        cursor_cmd "cursor channel cached 0" "cursor channel cached 0 sent" '^cursor: [0-9.]+ s: show [0-9]+, shown$' \
            && at_pointer "E7: the channel's cached shape" channel-cached 255 255 0
        cursor_cmd "cursor channel hide" "cursor channel hide sent" "^cursor: [0-9.]+ s: the server hides the pointer$" \
            && hidden "E7: hidden on the channel" channel-hide
        drop_pointer
    fi
    [ -n "${CONN:-}" ] && end_session
    # The control: the channel left out, the server sees it isn't open, and says so.
    SESSION_ENV=RUSTYTSC_MOUSE_CURSOR_CHANNEL=0 session E7b "screen mode id:i:1"
    if connected; then
        srv_wait "^mouse cursor channel: the client didn't open it$" 5 \
            && pass "E7b (control): without the channel the server sees it isn't open" || fail "E7b (control): $(mine | grep -a 'mouse cursor' | tr '\n' ';')"
        has "mouse cursor channel: open" && fail "E7b (control): the channel opened" || pass "E7b (control): no 'mouse cursor channel: open'"
        cmd "cursor channel new" "cursor channel new: the channel isn't open$" && pass "E7b (control): nothing to send it on"
        end_session
    fi
fi

# --- D7: the server hides the pointer -----------------------------------------------------
if want D7; then
    session D7 "screen mode id:i:1"
    if connected && sharp "D7: the desktop, before the pointer" start window; then
        keep_pointer
        point $(( BX + 130 )) $(( BY + 130 ))
        # The control: with a shape, the check around the pointer sees it.
        cursor_cmd "cursor new" "cursor new sent" "$SHAPE32" && arrow "D7 (control): a shape at the pointer" shown
        cursor_cmd "cursor hide" "cursor hide sent" "^cursor: [0-9.]+ s: the server hides the pointer$" && hidden "D7: the null system pointer" hide
        cursor_cmd "cursor transparent" "cursor transparent sent" '^cursor: [0-9.]+ s: show [0-9]+, fully transparent: hidden$' \
            && hidden "D7: a fully transparent 32-bpp shape" transparent
        cursor_cmd "cursor mono-hidden" "cursor mono-hidden sent" '^cursor: [0-9.]+ s: show [0-9]+, fully transparent: hidden$' \
            && hidden "D7: a transparent 1-bpp shape" mono
        cursor_cmd "cursor cached 0" "cursor cached 0 sent" '^cursor: [0-9.]+ s: show [0-9]+, shown$' && at_pointer "D7: shown again" back 255 0 255
        cursor_cmd "cursor idle" "cursor idle sent" "^cursor: [0-9.]+ s: the server hides the pointer$" && hidden "D7: hidden while the pointer rests" idle
        m=$(mark "$LOG")
        point $(( BX + 330 )) $(( BY + 330 ))
        srv_wait "^cursor: motion at [0-9]+,[0-9]+: back \(cached 0\)$" 3 && log_wait "$m" '^cursor: [0-9.]+ s: show [0-9]+, shown$' 3 \
            && pass "D7: the pointer moved: the server shows the shape again" || fail "D7: no shape after the motion: $(mine | tail -2 | tr '\n' ';')"
        sleep 0.5
        at_pointer "D7: back where the pointer moved" moved 255 0 255
        drop_pointer
    fi
    [ -n "${CONN:-}" ] && end_session
fi

# --- U15: in its own window ---------------------------------------------------------------
if want U15 && case_dirs U15 "desktopwidth:i:1600" "desktopheight:i:900"; then
    # The app can't draw from the session's own buffers here: copies in shared memory.
    export RUSTYTSC_TAB_SHARE=broken
    start_app --connect=U15
    unset RUSTYTSC_TAB_SHARE
    WIN='^U15 - rustytsc$'
    if app_connected; then
        sharp "U15: the desktop fills its window" start own 1
        if cmd "disp hold on" "disp hold on$"; then
            WHAT="U15: resized, the server holding its size"
            win_cmd "floating enable, resize set 1100 750"
            [[ ";$GOT" == *";held: not resized;"* ]] && pass "$WHAT: the layout came ($TOOK ms)" || fail "$WHAT: got ${GOT:-nothing}"
            sleep 1
            stretched "$WHAT: the picture stretches" held 1
            cmd "disp hold off" "disp hold off$"
        fi
        WHAT="U15: resized"
        win_cmd "resize set 1000 700"
        followed "$WHAT" && sharp "$WHAT: then the desktop takes the size, sharp" resized own 1
        shares U15 "tab: the session's GPU buffer can't be drawn here" "a buffer the app can't draw: back to shared memory"
    fi
    stop_app
fi

# --- U14: in a tab of the manager ---------------------------------------------------------
if want U14 && case_dirs U14; then
    start_app --manager
    WIN='^rustytsc - Connection Manager$'
    for i in $(seq 75); do win_rect | grep -q . && break; sleep 0.2; done
    sleep 1
    # The connection, as a double click in the list does: its first entry, at (100, 114)
    # in the manager's window (under the search; as R16 in launcher-smoke.sh). The session
    # asks for the password in the tab (as U20 there).
    read -r MX MY _ <<< "$(win_rect)"
    click $(( ${MX:-0} + 100 )) $(( ${MY:-0} + 114 )) 2
    if wait_line "session 1: asks for credentials (an account)" 20; then
        sleep 0.5; type_text "$RT_PASSWORD"; key 28
    else
        fail "U14: a double click at $(( ${MX:-0} + 100 )),$(( ${MY:-0} + 114 )) (the manager at ${MX:-?},${MY:-?}) started no connection: has the list's first entry moved?"
    fi
    if app_connected; then
        # The tab's width as the manager opens: odd here (the 1600-px output), even
        # elsewhere maybe.
        # An odd tab shows the picture one pixel short of its right edge.
        look start 1
        if PAD=1 placed tab; then
            odd "U14: the tab as the manager opens ($(( BW + 1 )) px wide)" start tab 1; TABW=$ODD_W
        else
            sharp "U14: the tab as the manager opens" start tab 1; TABW=$BW
        fi
        read -r _ _ MW MH <<< "$(win_rect)"
        # The manager's size for a 900x600 tab (TABW BH: the tab's area now).
        TW=$(( MW - TABW + 900 )) TH=$(( MH - BH + 600 ))
        if cmd "disp hold on" "disp hold on$"; then
            WHAT="U14: the manager resized, the server holding its size"
            win_cmd "floating enable, resize set $TW $TH"
            [[ ";$GOT" == *";held: not resized;"* ]] && pass "$WHAT: the layout came ($TOOK ms)" || fail "$WHAT: got ${GOT:-nothing}"
            sleep 1
            stretched "$WHAT: the picture stretches" held 1
            cmd "disp hold off" "disp hold off$"
        fi
        WHAT="U14: the manager resized"
        win_cmd "resize set $(( TW + 100 )) $(( TH + 40 ))"
        followed "$WHAT" 1000x640 && sharp "$WHAT: then the desktop takes the tab's size, sharp" resized tab 1
        # The pointer in the tab.
        keep_pointer
        point $(( BX + 130 )) $(( BY + 130 ))
        arrow "U14 (control): the local arrow at first" arrow
        cursor_cmd "cursor new" "cursor new sent" "$SHAPE32" && at_pointer "U14: the server's shape at the pointer" new 255 0 255
        point $(( BX + 330 )) $(( BY + 230 ))
        at_pointer "U14: it follows the pointer" moved 255 0 255
        cursor_cmd "cursor channel new" "cursor channel new sent" "$SHAPE32" && at_pointer "U14: it changes shape (the mouse cursor channel's)" channel 255 255 0
        cursor_cmd "cursor cached 0" "cursor cached 0 sent" '^cursor: [0-9.]+ s: show [0-9]+, shown$' && at_pointer "U14: and back" cached 255 0 255
        cursor_cmd "cursor idle" "cursor idle sent" "^cursor: [0-9.]+ s: the server hides the pointer$" && hidden "U14: hidden while the pointer rests" idle
        point $(( BX + 530 )) $(( BY + 330 ))
        srv_wait "^cursor: motion at [0-9]+,[0-9]+: back \(cached 0\)$" 3 && pass "U14: the pointer moved: the server shows it again" || fail "U14: no motion back at the server"
        sleep 0.5
        at_pointer "U14: back where the pointer moved" back 255 0 255
        drop_pointer
        ! grep -aqF "tab: the session's GPU buffer" "$LOG" || fail "U14: $(grep -aF "tab: the session's GPU buffer" "$LOG")"
        shares U14 "host: the app draws from our own buffers" "the pictures are the session's own buffers, not copies"
    fi
    stop_app
fi

# --- U14S: the pointer in a tab on a scaled output -------------------------------------------
# shape_size WHAT NAME SCALE R G B: the shape of that colour in a picture of the output in
# device pixels (grim -c): its box is 32x32, a pixel more or less (its edges are soft where
# the shape is drawn again), and its top left corner is at the pointer.
shape_size() {
    local x0 y0 x1 y1 w h ax ay
    grim -c -t ppm -s "$3" -o HEADLESS-1 "$W/$CASE-$2.ppm"
    read -r x0 y0 x1 y1 <<< "$($PIX "$W/$CASE-$2.ppm" find 0 0 "$PW" "$PH" "$4" "$5" "$6" 90)"
    [ -n "${y1:-}" ] || { fail "$1: the shape isn't in the picture"; return 1; }
    w=$(( x1 - x0 + 1 )) h=$(( y1 - y0 + 1 ))
    ax=$(awk -v a="$PX" -v s="$3" -v x="$x0" 'BEGIN { d = a * s - x; print (d >= -2 && d <= 2) }')
    ay=$(awk -v a="$PY" -v s="$3" -v y="$y0" 'BEGIN { d = a * s - y; print (d >= -2 && d <= 2) }')
    if [ "$w" -ge 31 ] && [ "$w" -le 33 ] && [ "$h" -ge 31 ] && [ "$h" -le 33 ] && [ "$ax$ay" = 11 ]; then
        pass "$1: the 32x32 shape is ${w}x$h device pixels, at the pointer"
    else
        fail "$1: the 32x32 shape is ${w}x$h device pixels at $x0,$y0 (the pointer at $PX,$PY logical, scale $3)"
    fi
}
# tab_at SCALE NAME: the tab's desktop is as large as its picture is in device pixels: the
# box of the desktop's green frame. And it is sharp: the frame's outer columns and rows, one
# pixel wide, have its colour and no other, at 125 % too, where GTK's place for the tab
# begins at a part of a device pixel.
tab_at() {
    local i x0 y0 x1 y1
    for i in $(seq 20); do
        grim -t ppm -s "$1" -o HEADLESS-1 "$W/$CASE-$2.ppm"
        read -r x0 y0 x1 y1 <<< "$($PIX "$W/$CASE-$2.ppm" find 0 0 "$PW" "$PH" 0 255 0 90)"
        [ -n "${y1:-}" ] && BW=$(( x1 - x0 + 1 )) BH=$(( y1 - y0 + 1 ))
        D=$(desk)
        [ "${BW:-}x${BH:-}" = "$D" ] && { pass "U14S: at scale $1 the tab's desktop is $D, a device pixel each"; sharp "$1" "$2" "$x0" "$y0" "$x1" "$y1"; return 0; }
        sleep 0.5
    done
    fail "U14S: at scale $1 the tab's picture is ${BW:-?}x${BH:-?} device pixels, its desktop $D"
    return 1
}
# sharp SCALE NAME X0 Y0 X1 Y1: that picture's frame, column by column across its left and
# right edges and row by row across the others: only the desktop's own colours, unmixed.
sharp() {
    local out
    out=$(python3 - "$W/$CASE-$2.ppm" "${@:3}" <<'P'
import sys
f = open(sys.argv[1], "rb").read().split(b"\n", 3)
w, h = map(int, f[1].split()); px = f[3]
x0, y0, x1, y1 = map(int, sys.argv[2:6])
at = lambda x, y: tuple(px[3 * (y * w + x):3 * (y * w + x) + 3])
mx, my = (x0 + x1) // 2 + 7, (y0 + y1) // 2 + 7
edges = {"left": [at(x0 + i, my) for i in range(6)], "right": [at(x1 - i, my) for i in range(6)],
         "top": [at(mx, y0 + i) for i in range(6)], "bottom": [at(mx, y1 - i) for i in range(6)]}
# A colour between the frame's green and the ground: neither.
mixed = {k: v for k, v in edges.items() if any(p[1] - p[0] > 8 and p != (0, 255, 0) for p in v) or v[0] != (0, 255, 0)}
print("sharp" if not mixed else mixed)
P
)
    [ "$out" = sharp ] && pass "U14S: at scale $1 the desktop's frame is sharp on every side" || fail "U14S: at scale $1 the desktop's frame is soft: $out"
}
# scale_told SCALE DEVICE WHAT: the server was last given this scale (within 5 s).
scale_told() {
    local i got
    for i in $(seq 25); do
        got=$(grep -aoE 'scale [0-9]+ %, device [0-9]+ %' "$W/rt-server.log" | tail -1)
        [ "$got" = "scale $1 %, device $2 %" ] && { pass "$3"; return 0; }
        sleep 0.2
    done
    fail "$3: the server has '${got:-no scale}'"
}
if want U14S; then
    # The library the app loads: libgtk-4.so.1.MMmm.p.
    GTK=$(readlink -f "$(ldd "$BIN/rustytsc" | awk '/libgtk-4/ { print $3 }')" | sed -nE 's/.*\.so\.[0-9]+\.([0-9]*)([0-9]{2})\.([0-9]+)$/4.\1.\3/p')
    echo "GTK: ${GTK:-unknown}"
    if ! smoke_outputs MAIN:3200x2000@0,0*2; then
        fail "U14S: no output at 200 %"
    elif case_dirs U14S; then
        PW=3200 PH=2000
        start_app --manager
        WIN='^rustytsc - Connection Manager$'
        for i in $(seq 75); do win_rect | grep -q . && break; sleep 0.2; done
        sleep 1
        read -r MX MY _ <<< "$(win_rect)"
        click $(( ${MX:-0} + 100 )) $(( ${MY:-0} + 114 )) 2
        if wait_line "session 1: asks for credentials (an account)" 20; then
            sleep 0.5; type_text "$RT_PASSWORD"; key 28
        else
            fail "U14S: a double click started no connection"
        fi
        if app_connected && tab_at 2 tab200; then
            scale_told 200 180 "U14S: the server is told 200 %"
            keep_pointer
            point 900 500
            cursor_cmd "cursor new" "cursor new sent" "$SHAPE32" && shape_size "U14S: at 200 %" shape200 2 255 0 255
            # The control: the check sees a shape twice as large (the same picture, taken at
            # twice the scale).
            [ -n "$(PW=6400 PH=4000; shape_size x control 4 255 0 255 | grep '^FAIL: x: the 32x32 shape is 6[2-6]x6[2-6] ')" ] \
                && pass "U14S (control): one of 64 device pixels fails it" || fail "U14S (control): a shape of 64 pixels passes"
            # Another scale under the open tab.
            if smoke_outputs MAIN:2000x1250@0,0*1.25; then
                PW=2000 PH=1250
                tab_at 1.25 tab125
                scale_told 125 140 "U14S: and 125 % once the output has that"
                point 910 510
                # (The server's resize gave the local arrow back.)
                cursor_cmd "cursor channel new" "cursor channel new sent" "$SHAPE32" && shape_size "U14S: at 125 %" shape125 1.25 255 255 0
            else
                fail "U14S: no output at 125 %"
            fi
            drop_pointer
        fi
        stop_app
    fi
    smoke_one_output > /dev/null
fi

# --- B9: the scale of a session's own window -------------------------------------------------
if want B9; then
    # at_start: the first scale of this connection, the one it connected with.
    at_start() { mine | grep -aoE '^scale [0-9]+ %, device [0-9]+ %' | head -1; }
    if ! smoke_outputs MAIN:2000x1250@0,0*1.25; then
        fail "B9: no output at 125 %"
    else
        session B9 "screen mode id:i:1"
        if connected; then
            [ "$(at_start)" = "scale 125 %, device 140 %" ] && pass "B9: at 125 % the server is told so as the session connects" || fail "B9: at 125 % the session connects with '$(at_start)'"
            [ "$(mine | grep -ac '^scale ')" = 1 ] && pass "B9: and nothing else after" || fail "B9: scales told: $(mine | grep -a '^scale ' | tr '\n' ';')"
            # As many pixels as before: only the scale is new.
            if smoke_outputs MAIN:2000x1250@0,0*2; then scale_told 200 180 "B9: the output at 200 %, the desktop's size the same: the server is told"; else fail "B9: no output at 200 %"; fi
            end_session
        fi
        session B9f "screen mode id:i:1" "desktopscalefactor:i:150"
        if connected; then
            [ "$(at_start)" = "scale 150 %, device 180 %" ] && [ "$(mine | grep -ac '^scale ')" = 1 ] && pass "B9: a file's own 150 % wins over the output's 200 %" \
                || fail "B9: with a file's 150 %: $(mine | grep -a '^scale ' | tr '\n' ';')"
            end_session
        fi
    fi
    smoke_one_output > /dev/null
fi

# --- C6: monitor hotplug ------------------------------------------------------------------
# shot_out NAME OUTPUT DX: that output's picture ($CASE-NAME.ppm) is the desktop from DX,0,
# 1:1.
shot_out() {
    smoke_shot "$CASE-$1" "$2" 1
    GRID_OUT=$($GRID "$W/$CASE-$1.ppm" check 0 0 1600 1000 "${D%x*}" "${D#*x}" "$3" 0)
}
# outs WHAT STAGE: each output shows its part of the desktop D, 1:1 (pictures
# $CASE-STAGE-OUTPUT.ppm).
outs() {
    local o x=0 all=1
    for o in HEADLESS-1 ${OUT2:-}; do
        shot_out "$2-$o" "$o" "$x" || { fail "$1: $o: $GRID_OUT"; all=; }
        x=$(( x + 1600 ))
    done
    [ -n "$all" ] && pass "$1: each output shows its part of the $D desktop, 1:1"
}
# hotplug MARK LOG_MARK T0 STAGE WHAT N LAYOUT SIZE: after a change of outputs at T0 (ms;
# MARK, the server log's; LOG_MARK, the session's), the session's "monitors changed:",
# the server's layout and its resize within 2 s, N windows, each output 1:1.
hotplug() {
    local m=$1 lm=$2 t0=$3 stage=$4 i took
    shift 4
    for i in $(seq 50); do since "$W/rt-server.log" "$m" | grep -aqxF "rt-server: connection $CONN: resized to $4" && break; sleep 0.1; done
    took=$(( $(now_ms) - t0 ))
    if since "$W/rt-server.log" "$m" | grep -aqxF "rt-server: connection $CONN: resized to $4"; then
        [ "$took" -le 2000 ] && pass "$1: the server resized to $4, $took ms after the change" || fail "$1: resized to $4 only after $took ms"
    else
        fail "$1: no 'resized to $4': $(mine | tail -3 | tr '\n' ';')"
    fi
    since "$W/rt-server.log" "$m" | grep -aqxF "rt-server: connection $CONN: layout $3" && pass "$1: the server's layout: $3" || fail "$1: no 'layout $3'"
    log_wait "$lm" "monitors changed: $2 monitor\(s\), $4 desktop" 1 && pass "$1: 'monitors changed: $2 monitor(s), $4 desktop'" || fail "$1: no 'monitors changed: $2 monitor(s), $4 desktop': $(grep -a 'monitor' "$LOG" | tail -2 | tr '\n' ';')"
    wait_wins "$2" . 10 "$APP_ID" && pass "$1: $2 window(s)" || fail "$1: windows: $(wins_out "$APP_ID" | tr '\n' ';')"
    sleep 1
    D=$(desk)
    outs "$1" "$stage"
}
if want C6; then
    if [ -z "$GPU" ]; then
        required C6 "no EGL here ($(grep -a 'capability gpu' "$W/capabilities.txt")): one window per output needs it"
    elif smoke_outputs MAIN:1600x1000@0,0 OUT2:1600x1000@1600,0; then
        # No connection bar: its strip at the top would cover the desktop's frame.
        session C6 "screen mode id:i:2" "use multimon:i:1" "displayconnectionbar:i:0"
        if connected 2; then
            mine | grep -aq "post-connect .* desktop=3200x1000 monitors=2 " && pass "C6: two monitors at the start, 3200x1000" || fail "C6: $(mine | grep -a post-connect)"
            D=$(desk)
            outs "C6: at the start" start
            m=$(mark "$W/rt-server.log"); lm=$(mark "$LOG"); t0=$(now_ms)
            smoke_unplug OUT2
            hotplug "$m" "$lm" "$t0" unplugged "C6: an output unplugged" 1 "1 monitor(s): 1600x1000 at 0,0 primary" 1600x1000
            m=$(mark "$W/rt-server.log"); lm=$(mark "$LOG"); t0=$(now_ms)
            smoke_outputs MAIN:1600x1000@0,0 OUT2:1600x1000@1600,0 || fail "C6: the output not made again"
            hotplug "$m" "$lm" "$t0" back "C6: the output back" 2 "2 monitor(s): 1600x1000 at 0,0 primary; 1600x1000 at 1600,0" 3200x1000
            end_session
        fi
    else
        fail "C6: no second output"
    fi
    # Two of three outputs chosen, and one of those two goes: the third takes its ID, and
    # must stay out of the session.
    if [ -n "$GPU" ] && smoke_outputs MAIN:1600x1000@0,0 OUT2:1600x1000@1600,0 OUT3:1600x1000@3200,0; then
        session C6 "screen mode id:i:2" "use multimon:i:1" "selectedmonitors:s:0,1" "displayconnectionbar:i:0"
        if connected 2; then
            m=$(mark "$W/rt-server.log"); lm=$(mark "$LOG"); t0=$(now_ms)
            chosen=$OUT2
            smoke_unplug OUT2
            hotplug "$m" "$lm" "$t0" chosen-gone "C6: one of the two chosen outputs unplugged" 1 "1 monitor(s): 1600x1000 at 0,0 primary" 1600x1000
            m=$(mark "$W/rt-server.log"); lm=$(mark "$LOG"); t0=$(now_ms)
            OUT2=$chosen # the same output again, by its name, not another one made
            smoke_outputs MAIN:1600x1000@0,0 OUT2:1600x1000@1600,0 OUT3:1600x1000@3200,0 || fail "C6: the chosen output not made again"
            hotplug "$m" "$lm" "$t0" chosen-back "C6: the chosen output back" 2 "2 monitor(s): 1600x1000 at 0,0 primary; 1600x1000 at 1600,0" 3200x1000
            end_session
        fi
    elif [ -n "$GPU" ]; then
        fail "C6: no third output"
    fi
    smoke_one_output > /dev/null
fi

# The server waits between events: its CPU time over the run, a small share of its length
# (a loop that never waits, as with a wake event left set, takes a whole core).
SRV_PID=$(pgrep -P "${RT_PID:-0}" | head -1)
if [ -n "$SRV_PID" ] && [ -r "/proc/$SRV_PID/stat" ]; then
    ticks=$(awk '{ print $14 + $15 }' "/proc/$SRV_PID/stat")
    secs=$(( $(date +%s) - SRV_T0 ))
    share=$(( ticks * 100 / ( $(getconf CLK_TCK) * (secs > 0 ? secs : 1) ) ))
    [ "$share" -le 20 ] && pass "rt-server: $share % of a core over the run's $secs s (it waits between events)" \
        || fail "rt-server: $share % of a core over the run's $secs s: a loop that doesn't wait?"
else
    fail "rt-server: no process to measure (RT_PID ${RT_PID:-none})"
fi

if [ "$KEEP" = --keep ]; then
    # Left running on purpose: not stopped at the exit.
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY, rt-server on $RT_HOST, logs in $W"
    kill "$WATCHDOG" 2> /dev/null
else
    stop
fi
[ $FAILED = 0 ] && echo "all passed (logs in $W)" || echo "some failed (logs in $W)"
exit $FAILED
