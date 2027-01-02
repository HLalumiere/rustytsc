#!/usr/bin/env bash
# Smoke test for the graphics pipeline, without a remote computer: rustytsc-session against
# rt-server, our own test server on this machine (tests/smoke/rt-server.sh), started with
# --gfx: it opens the graphics channel (MS-RDPEGFX), confirms the client's highest version,
# draws its desktop on a surface, and on command draws with SolidFill, SurfaceToSurface,
# the cache, uncompressed and planar pixels and H.264 (AVC420, libx264), or plays moving
# frames paced by the client's acknowledgements (tests/testserver/rt-gfx.c). It keeps the
# picture the surface should show; "gfx dump" writes it out, and the pictures of the output
# (grim) are compared with it pixel by pixel (tests/smoke/grid.py, within a tolerance for
# H.264). Checked too from the session's log and the server's. These are the live cases
# (tests/live/cases.toml) it stands in for, in part:
#   A1   EGL and the GPU pipeline ("rendering with EGL/GLES", "graphics: GPU pipeline"),
#        the server's desktop shown, the title "127.0.0.1 - Remote Desktop Connection", no
#        connection bar (a window). The control: the pipeline off in the file and full
#        screen with the bar: the same checks see neither line and a bar;
#   D1   a known picture drawn in steps (fills, uncompressed and planar pixels, a partial
#        update, a scroll-like SurfaceToSurface, the cache): after each, the window is the
#        server's picture, pixel for pixel: no garbage, black or stale area. The control:
#        a fill the server keeps but doesn't send ("gfx break on"): the check sees the
#        stale area;
#   C4   "span monitors" over two outputs, 9600 pixels wide in all: the server draws it on
#        one surface, wider than the 8192 a single monitor may be, as Windows does for
#        RemoteApp over several monitors: every pixel shows, planar ones across it too;
#   D3   software H.264 (--decoder=software): AVC420 pictures, a key frame then a P frame,
#        shown in the right colours (within 24, 99 %); the statistics say "Decode: H.264
#        software (libavcodec)" (--stats, --debug=stats), no decoding error in the log. The
#        controls: before any H.264 the statistics say otherwise; inverted colours fail the
#        comparison; with H.264 and AVC444 off in the file the server isn't allowed
#        AVC420 (H.264 alone off: a SKIP naming the issue, the 10.x sets still allow it);
#   D10  the GPU's decoder made to fail mid-stream (--test-decoder-fail), too late in the
#        stream to replay it: the client asks for the pipeline anew, and the picture is the
#        server's again within 2 seconds, the play going on. D10b, the server not answering
#        that ("gfx caps ignore") nor sending a key frame when asked to draw afresh, as
#        Windows doesn't: the client connects again within 12 seconds, and shows the new
#        connection's desktop. Needs a GPU that decodes H.264 (a SKIP without);
#   D12  a graphics message that can't be followed ("gfx bad"), with the GPU and with
#        FreeRDP's own drawing: connected again once, the desktop shown; the second time
#        the session ends, saying that the picture stopped;
#   D13  HEVC turned on: this server, which knows nothing of it, is offered our own
#        capability for it and none of Microsoft's (11.1 to 11.5), takes the version it
#        knows, and its desktop shows. The control: HEVC off, as it is at first: neither.
#        Needs a GPU that decodes HEVC (a SKIP without);
#   D6   frame pacing: 30 frames a second for 34 s; the client acknowledges them, 3 at
#        most in flight, none held, its own queues ("waiting", "unacknowledged" in --debug=stats) near 0; the
#        window hidden 5 s (sway's scratchpad): the client sends Suppress Output within
#        1.5 s and the server stops drawing; shown again, display updates are allowed and
#        the server draws within a second, no backlog after. Hidden again with the server
#        ignoring Suppress Output ("gfx suppress ignore"): the client's slow
#        acknowledgements (one every 500 ms) slow it to 1 to 4 frames a second, and it
#        goes on within a second of the restore. The control: the server ignoring
#        acknowledgements ("gfx acks ignore") holds frames, and the check sees it;
#   H4   the --features system build (FreeRDP from the system, freerdp3-dev): ldd shows
#        the system's libfreerdp3, not a vendored one (the control: the vendored build's
#        ldd); A1's and D1's checks with it.
# What stays live: Windows' own pipeline (AVC444, progressive, ClearCodec, its caching and
# its frame pacing), a real video and how it looks, a real GPU's decoding (D2, D8), the
# CPU budget (D5), and real menus, tooltips and dragged windows (D1's look).
#
# Usage: scripts/gfx-smoke.sh [--keep]
#   CASES="A1 D1" runs only those. It runs itself inside tests/smoke/headless-env.sh.
#   Build first: scripts/cargo.sh build -p rustytsc-session; rt-server builds itself
#   (scripts/test-server.sh --build-rt-server, with libavcodec for H.264 where pkg-config
#   finds it). H4 needs the system build: CARGO_TARGET_DIR=<target>-system
#   scripts/cargo.sh build -p rustytsc-session --features system (or say where it is with
#   RUSTYTSC_SYSTEM_TARGET_DIR, as crates/livetest does). Logs and pictures in /tmp/rt-gfx
#   (SMOKE_DIR), the server on 127.0.0.1:33901 (RT_PORT). Every case needs the GPU path
#   (EGL): without it they are skipped, unless SMOKE_REQUIRE_GPU is set (CI), where they
#   fail; the same for H.264 (SMOKE_REQUIRE_H264) and the system build
#   (SMOKE_REQUIRE_SYSTEM).
#   Interrupted (INT, TERM, a hangup), past 10 minutes, or ended early by an error, it
#   stops the sessions, the server and sway; killed outright (KILL), the server still ends
#   a minute after the watchdog would have fired.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
TARGET=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}
BIN=$TARGET/debug
# The system build: as crates/livetest's binary("system") finds it.
SYS_BIN=${RUSTYTSC_SYSTEM_TARGET_DIR:-${TARGET%/}-system}/debug
W=${SMOKE_DIR:-/tmp/rt-gfx}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
RT_PORT=${RT_PORT:-33901}
source "$ROOT/tests/smoke/rt-server.sh"
PIX="python3 $ROOT/tests/smoke/pix.py"
GRID="python3 $ROOT/tests/smoke/grid.py"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
skip() { echo "SKIP: $*"; }
want() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }
# required VAR WHAT WHY: a SKIP, or a FAIL where VAR (SMOKE_REQUIRE_...) says the machine
# has it.
required() {
    if [ -n "${!1:-}" ]; then fail "$2: $3, where $1 requires it"; else skip "$2 ($3)"; fi
}

[ -x "$BIN/rustytsc-session" ] || { echo "$BIN/rustytsc-session is missing: scripts/cargo.sh build -p rustytsc-session"; exit 2; }
for tool in swaymsg python3 openssl gcc stdbuf grim ldd; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

# Only this run's sessions (see smoke_kill), the server and sway. Once: the signal traps
# run it, then the exit trap again.
SESSIONS="^($BIN|$SYS_BIN)/rustytsc-session "
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "$SESSIONS"
    smoke_kill KILL "$SESSIONS"
    rt_stop_server
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the sessions, the server and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
rt_build_server || exit 2
smoke_start_sway <<< 'default_floating_border none' || { stop; exit 2; }
source "$ROOT/tests/smoke/outputs.sh"
smoke_box
SECS=600
RT_LIFETIME=$(( SECS + 60 ))
[ "$KEEP" = --keep ] && RT_LIFETIME=3600
rt_start_server --gfx || { stop; exit 2; }
smoke_watchdog "$SECS"

# What draws: every case here needs the GPU path (the pipeline's own drawing).
"$BIN/rustytsc-session" --capabilities < /dev/null > "$W/capabilities.txt" 2>&1
echo "renderer: $(grep -a 'capability gpu' "$W/capabilities.txt")"
GPU=
grep -aq "capability gpu: yes" "$W/capabilities.txt" && GPU=1
NO_GPU="no EGL here ($(grep -a 'capability gpu' "$W/capabilities.txt" || echo "no 'capability gpu' line")): the GPU pipeline needs it"
# H.264: rt-server built with libavcodec (scripts/test-server.sh, where pkg-config finds
# it); whether it has libx264 the server says at each sign-in ("H.264: libx264").
H264=
ldd "$RT_BIN" | grep -q libavcodec && H264=1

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
has() { grep -aqF -- "$1" "$LOG"; }
# log_wait MARK ERE SECS: a line of the case's log after MARK matches.
log_wait() {
    local i
    for i in $(seq $(( $3 * 10 ))); do since "$LOG" "$1" | grep -aqE -- "$2" && return 0; sleep 0.1; done
    return 1
}
# The desktop's size at the server now, WxH.
desk() { mine | grep -aoE 'desktop=[0-9]+x[0-9]+ |resized to [0-9]+x[0-9]+$|already [0-9]+x[0-9]+$' | tail -1 | grep -oE '[0-9]+x[0-9]+'; }
# cmd LINE ANSWER: a command for the case's connection only, and its answer (grep -E,
# after "connection N: ").
cmd() { rt_command "@$CONN $1" "^rt-server: connection $CONN: $2" > /dev/null || { fail "$CASE: no answer to '$1'"; return 1; }; }
# gfx LINE: a drawing command, answered "... sent (frame F)"; then its frame acknowledged
# (5 s at most).
gfx() {
    local f
    cmd "gfx $1" "gfx $1 (sent|failed)" || return 1
    f=$(mine | grep -aE "^gfx $1 (sent|failed)" | tail -1)
    [[ $f == *" sent "* ]] || { fail "$CASE: 'gfx $1': $f"; return 1; }
    f=$(grep -oE 'frame [0-9]+' <<< "$f" | grep -oE '[0-9]+')
    srv_wait "^graphics: frame $f acknowledged" 5 || { fail "$CASE: frame $f ('gfx $1') not acknowledged in 5 s"; return 1; }
}
WIN_RE='127\.0\.0\.1 - Remote Desktop Connection'

# The live runner's panel's pipes (--test-fd=4,5 in SESSION_ARGS, which the --test-...
# options need): opened read-write, they never end and need no process at the other end.
mkfifo "$W/panel-in" "$W/panel-out"

# session ID [RDP LINE...]: a session on rt-server, the account on descriptor 9, in the
# background, with SESSION_BIN (else the debug build) and SESSION_ARGS. Sets SPID, LOG,
# CASE and SERVER_MARK.
session() {
    CASE=$1
    LOG=$W/$1.log
    shift
    CONN=
    rt_rdp "$W/$CASE.rdp" "$@"
    SERVER_MARK=$(mark "$W/rt-server.log")
    "${SESSION_BIN:-$BIN}/rustytsc-session" "$W/$CASE.rdp" --trust-file --cert-fingerprint="$RT_FP" ${SESSION_ARGS:-} \
        --credentials-fd=9 9< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") 4<> "$W/panel-in" 5<> "$W/panel-out" < /dev/null > "$LOG" 2>&1 &
    SPID=$!
}
# stop_session: a case's session that didn't come up, ended (one that signs in late would
# stand beside the next case's window). Its case has failed already.
stop_session() { smoke_end "$SPID"; CONN=; }
# connected: the session signs in (40 s at most) and shows its window; the server names
# its connection (CONN). One that doesn't is stopped.
connected() { came_up || { stop_session; return 1; }; }
came_up() {
    if ! rt_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 40 || ! has "signed in to the remote computer"; then
        fail "$CASE: no sign-in"; tail -5 "$LOG"; return 1
    fi
    wait_wins 1 . 10 "$APP_ID" || { fail "$CASE: windows: $(wins_out "$APP_ID" | tr '\n' ';')"; return 1; }
    CONN=$(srv | grep -aoE '^rt-server: connection [0-9]+: from ' | tail -1 | grep -oE '[0-9]+')
    [ -n "$CONN" ] || { fail "$CASE: no connection at the server"; return 1; }
}
# gfx_up [RESIZE]: the pipeline confirmed and the desktop drawn on it at the desktop's
# size now, its frame acknowledged. RESIZE: after Display Control's first layout answered
# (the window's size: the desktop shown 1:1).
gfx_up() {
    local d i f
    srv_wait "^graphics: version .* confirmed" 15 || { fail "$CASE: no graphics pipeline: $(mine | grep -a 'graphics' | tr '\n' ';')"; return 1; }
    if [ -n "${1:-}" ]; then
        srv_wait "^display control: open, capabilities sent$" 10 && srv_wait "^(resized to|already) [0-9]+x[0-9]+$" 5 \
            || { fail "$CASE: the desktop didn't take the window's size: $(mine | grep -aE 'display|layout|resized' | tr '\n' ';')"; return 1; }
    fi
    for i in $(seq 50); do
        d=$(desk)
        f=$(mine | grep -aE "^graphics: desktop " | tail -1)
        [[ $f == "graphics: desktop $d on surface 1 (frame "* ]] && break
        sleep 0.1
    done
    [[ $f == "graphics: desktop $d on surface 1 (frame "* ]] || { fail "$CASE: no desktop drawn at $d: ${f:-nothing}"; return 1; }
    f=$(grep -oE 'frame [0-9]+' <<< "$f" | grep -oE '[0-9]+')
    srv_wait "^graphics: frame $f acknowledged" 5 || { fail "$CASE: the desktop's frame $f not acknowledged"; return 1; }
    D=$d
    sleep 0.5
}
# end_session: its window closed as its close button does; it ends (10 s), the server sees
# the connection end; no panic, no FreeRDP [ERROR] line in its log.
end_session() {
    local i
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
    for i in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
    if kill -0 "$SPID" 2> /dev/null; then
        fail "$CASE: still running 10 s after its window closed"
        smoke_kill TERM "$SESSIONS"; sleep 1; smoke_kill KILL "$SESSIONS"
    fi
    wait "$SPID" 2> /dev/null
    srv_wait "^ended " 10 || fail "$CASE: the server didn't see the connection end"
    has panicked && fail "$CASE: a panic ($(grep -a -m1 panicked "$LOG"))"
    grep -aq '\[ERROR\]' "$LOG" && fail "$CASE: an error in its log: $(grep -a -m2 '\[ERROR\]' "$LOG" | tr '\n' ';')"
    return 0
}

# shown NAME [X Y W H TOL MINFRAC]: the output's picture ($CASE-NAME.ppm) is the server's
# picture ($CASE-NAME-ref.ppm, "gfx dump"): the desktop found by its green frame at the
# window's content rect, 1:1 (its size the desktop's), and the pixels (all of them, or the
# box X Y W H of the desktop) the same, within 12 (or TOL, MINFRAC of them). The drawing
# may land a moment later: tried for 3 s. SHOWN_OUT: what grid.py said; status 1 when
# not the same, 2 when the desktop isn't found where it should be.
shown() {
    local name=$1 x=${2:-0} y=${3:-0} w=${4:-} h=${5:-} t0 rect rc
    cmd "gfx dump $W/$CASE-$name-ref.ppm" "gfx dump .*: [0-9]+x[0-9]+ written$" || { SHOWN_OUT="no dump"; return 2; }
    [ -n "$w" ] || { w=${D%x*}; h=${D#*x}; }
    t0=$(now_ms)
    while :; do
        grim -t ppm "$W/$CASE-$name.ppm"
        BOX=$($GRID "$W/$CASE-$name.ppm" find 0 0 "$SWAY_W" "$SWAY_H")
        rect=$(wins_out "$APP_ID" | head -1 | cut -d'|' -f4)
        if [ "$BOX" != "$rect" ] || [ "$(cut -d' ' -f3,4 <<< "$BOX" | tr ' ' x)" != "$D" ]; then
            SHOWN_OUT="the desktop ($D) not found 1:1 at the window's content ($rect): the frame at ${BOX:-none}"; rc=2
        else
            read -r BX BY _ <<< "$BOX"
            SHOWN_OUT=$($GRID "$W/$CASE-$name.ppm" same $(( BX + x )) $(( BY + y )) "$W/$CASE-$name-ref.ppm" "$x" "$y" "$w" "$h" ${6:-} ${7:-}); rc=$?
        fi
        [ $rc = 0 ] && break
        [ $(( $(now_ms) - t0 )) -ge 3000 ] && break
        sleep 0.3
    done
    SHOWN_OUT+="; looked for $(( $(now_ms) - t0 )) ms"
    return $rc
}
# same WHAT NAME [X Y W H TOL MINFRAC]: shown, a PASS or a FAIL.
same() {
    local what=$1
    shift
    if shown "$@"; then pass "$what ($SHOWN_OUT)"; else fail "$what: $SHOWN_OUT"; fi
}
# differs WHAT NAME [...]: the control: shown sees the picture differ (status 1).
differs() {
    local what=$1 rc
    shift
    shown "$@"; rc=$?
    if [ $rc = 1 ]; then pass "$what: the check sees it ($SHOWN_OUT)"; else fail "$what: wanted a difference: $SHOWN_OUT"; fi
}

# --- A1: EGL, the GPU pipeline, the title, no bar ----------------------------------------
# a1 PREFIX: A1's checks on the case's session (a window, --debug=window).
a1() {
    local p=$1
    has "rendering with EGL/GLES" && pass "$p: 'rendering with EGL/GLES' ($(grep -a -m1 'rendering with EGL' "$LOG"))" || fail "$p: no 'rendering with EGL/GLES'"
    has "graphics: GPU pipeline" && pass "$p: 'graphics: GPU pipeline'" || fail "$p: no 'graphics: GPU pipeline'"
    mine | grep -aq "^graphics: version .* confirmed" && pass "$p: the server confirmed $(mine | grep -aoE '^graphics: version .* confirmed.*' | sed 's/^graphics: //')"
    wait_wins 1 "\|$WIN_RE\|0\|" 2 "$APP_ID" && pass "$p: the title is '127.0.0.1 - Remote Desktop Connection', not full screen" \
        || fail "$p: the window: $(wins_out "$APP_ID" | tr '\n' ';')"
    grep -aq "^window: bar created" "$LOG" && fail "$p: a connection bar was made" || pass "$p: no connection bar (a window)"
    same "$p: the server's desktop shows, 1:1" a1
}
a1_case() {
    local p=$1
    SESSION_ARGS="--debug=window" session "$p" "screen mode id:i:1"
    if connected && gfx_up resize; then
        a1 "$p"
    fi
    [ -n "$CONN" ] && end_session
}
if want A1; then
    if [ -z "$GPU" ]; then
        required SMOKE_REQUIRE_GPU A1 "$NO_GPU"
    else
        a1_case A1
        # The control: the pipeline off in the file, full screen with the bar: the server
        # sees no pipeline, the session neither line, and there is a bar.
        SESSION_ARGS="--debug=window" session A1b "screen mode id:i:2" "displayconnectionbar:i:1" "rustytsc graphics pipeline:i:0"
        if connected; then
            srv_wait "^graphics: offered, the client supports it: no;" 5 && pass "A1b (control): the pipeline off: the server sees the client without it" \
                || fail "A1b (control): $(mine | grep -a 'graphics' | tr '\n' ';')"
            rt_wait "$LOG" "^window: bar created" 5
            sleep 2
            has "graphics: GPU pipeline" && fail "A1b (control): 'graphics: GPU pipeline' all the same" || pass "A1b (control): no 'graphics: GPU pipeline'"
            grep -aq "^window: bar created" "$LOG" && pass "A1b (control): full screen with the bar: the check sees a bar" || fail "A1b (control): no 'window: bar created'"
            wait_wins 1 "\|$WIN_RE\|0\|" 1 "$APP_ID" && fail "A1b (control): a window, not full screen" || pass "A1b (control): full screen: the window check sees it"
            end_session
        fi
    fi
fi

# --- D1: drawing in steps, compared with the server's picture -------------------------------
# d1 PREFIX: the steps on the case's session, each compared.
d1() {
    local p=$1
    same "$p: the desktop (two SolidFills)" base
    cmd "gfx codec uncompressed" "gfx codec uncompressed$" \
        && gfx "image 100 100 320 160 0" && same "$p: uncompressed pixels" uncompressed
    gfx "fill 460 100 200 160 FF8000" && same "$p: a SolidFill" fill
    cmd "gfx codec planar" "gfx codec planar$" \
        && gfx "image 700 100 400 240 3" && same "$p: planar pixels" planar
    gfx "fill 760 164 64 64 0000FF" && same "$p: a partial update (a fill inside the planar picture)" partial
    # A scroll: the band from 120 to 340 moved up 20 pixels (over itself), then the rows
    # it uncovered filled.
    gfx "move 100 120 1000 220 100 100" && gfx "fill 100 320 1000 20 A0A0A0" && same "$p: a scroll (SurfaceToSurface over itself)" scroll
    gfx "cache 700 100 128 96 1300 500" && gfx "cache 700 100 128 96 1300 650" && same "$p: the cache (SurfaceToCache, CacheToSurface twice)" cache
    # The control: a fill kept by the server, not sent: the check sees the stale area.
    if cmd "gfx break on" "gfx break on$"; then
        gfx "fill 200 500 300 200 00C0C0" && differs "$p (control): a fill not sent" stale 200 500 300 200
        cmd "gfx break off" "gfx break off$"
        gfx "redraw" && same "$p: whole again after a redraw (planar, the whole desktop)" redraw
    fi
}
d1_case() {
    local p=$1
    session "$p" "screen mode id:i:1"
    if connected && gfx_up resize; then
        d1 "$p"
    fi
    [ -n "$CONN" ] && end_session
}
if want D1; then
    if [ -z "$GPU" ]; then required SMOKE_REQUIRE_GPU D1 "$NO_GPU"; else d1_case D1; fi
fi

# --- C4: one surface wider than 8192 ------------------------------------------------------
# wide WHAT NAME: both outputs together are the server's picture, pixel for pixel.
wide() {
    local i
    cmd "gfx dump $W/$CASE-$2-ref.ppm" "gfx dump .*: 9600x1000 written$" || return
    for i in 1 2 3 4; do
        grim -t ppm "$W/$CASE-$2.ppm"
        SHOWN_OUT=$($GRID "$W/$CASE-$2.ppm" same 0 0 "$W/$CASE-$2-ref.ppm" 0 0 9600 1000) && { pass "$1 ($SHOWN_OUT)"; return; }
        sleep 0.5
    done
    fail "$1: $SHOWN_OUT"
}
if want C4; then
    if [ -z "$GPU" ]; then
        required SMOKE_REQUIRE_GPU C4 "$NO_GPU"
    elif smoke_outputs MAIN:4800x1000@0,0 OUT2:4800x1000@4800,0; then
        session C4 "screen mode id:i:2" "span monitors:i:1" "displayconnectionbar:i:0" "dynamic resolution:i:0"
        if rt_wait "$LOG" "signed in to the remote computer" 40 && wait_wins 2 . 10 "$APP_ID"; then
            CONN=$(srv | grep -aoE '^rt-server: connection [0-9]+: from ' | tail -1 | grep -oE '[0-9]+')
            if gfx_up; then
                [ "$D" = 9600x1000 ] && pass "C4: the desktop is $D on one surface" || fail "C4: the desktop is $D, not 9600x1000"
                wide "C4: the desktop across both outputs" base
                cmd "gfx codec planar" "gfx codec planar$" && gfx "image 4600 100 4400 240 3" \
                    && wide "C4: planar pixels across the outputs and past 8192" planar
            fi
        else
            fail "C4: no session over both outputs: $(tail -3 "$LOG" | tr '\n' ';')"
        fi
        [ -n "$CONN" ] && end_session || stop_session
    else
        fail "C4: no second output"
    fi
    smoke_one_output > /dev/null
fi

# --- D3: software H.264 -------------------------------------------------------------------
# decode_line MARK: the statistics' last Decode line after MARK, waited for (they come
# every 5 s).
decode_line() {
    log_wait "$1" "^stats: Decode " 12
    since "$LOG" "$1" | grep -a "^stats: Decode " | tail -1 | sed 's/^stats: Decode *//'
}
if want D3; then
    if [ -z "$GPU" ]; then
        required SMOKE_REQUIRE_GPU D3 "$NO_GPU"
    elif [ -z "$H264" ]; then
        required SMOKE_REQUIRE_H264 D3 "rt-server built without libavcodec (no libavcodec-dev?): no H.264 to send"
    else
        # The statistics (--stats) cover the window's top left corner: the pictures are
        # compared away from it.
        SESSION_ARGS="--stats --debug=stats --decoder=software" session D3 "screen mode id:i:1"
        if connected && gfx_up resize; then
            m=$(mark "$LOG")
            dec=$(decode_line "$m")
            [[ $dec == "H.264 software"* ]] && fail "D3 (control): before any H.264: '$dec'" \
                || pass "D3 (control): before any H.264 the statistics say '$dec'"
            if mine | grep -aq "^graphics: offered, .*; H.264: none"; then
                required SMOKE_REQUIRE_H264 D3 "$(mine | grep -aoE 'H.264: none.*')"
            elif cmd "gfx codec avc420" "gfx codec avc420"; then
                if mine | grep -aqx "gfx codec avc420"; then
                    m=$(mark "$LOG")
                    gfx "image 700 400 640 384 5" && same "D3: an H.264 key frame, the right colours (within 24, 99 %)" key 700 400 640 384 24 0.99
                    gfx "image 700 400 640 384 6" && same "D3: an H.264 P frame, the right colours" pframe 700 400 640 384 24 0.99
                    gfx "fill 760 460 256 128 40C040" && gfx "image 900 500 320 192 1" && same "D3: a fill, then H.264 over part of it" mixed 700 400 640 384 24 0.99
                    dec=$(decode_line "$m")
                    [[ $dec == "H.264 software (libavcodec)"* ]] && pass "D3: the statistics say 'Decode: $dec'" || fail "D3: Decode: '${dec:-no line}'"
                    codec=$(since "$LOG" "$m" | grep -a "^stats: Codec " | tail -1 | sed 's/^stats: Codec *//')
                    [[ $codec == "H.264 AVC420"* ]] && pass "D3: 'Codec: $codec'" || fail "D3: Codec: '${codec:-no line}'"
                    # The control: the colours inverted: the comparison sees it.
                    if cmd "gfx break on" "gfx break on$"; then
                        gfx "image 700 400 640 384 6" && differs "D3 (control): inverted colours" inverted 700 400 640 384 24 0.99
                        cmd "gfx break off" "gfx break off$"
                        gfx "image 700 400 640 384 7" && same "D3: right again" again 700 400 640 384 24 0.99
                    fi
                    # The desktop made again at the same size: a new surface, and a decoder
                    # that has seen nothing, so the server's stream starts anew as well.
                    cmd "draw surface" "draw surface$" \
                        && gfx "image 700 400 640 384 8" && same "D3: H.264 on a surface made again at the same size" remade 700 400 640 384 24 0.99
                    errs=$(grep -aiE "H\.264|decod|graphics pipeline:|switching to shm" "$LOG" | grep -avE "^stats: | perf: " | head -3)
                    [ -z "$errs" ] && pass "D3: no decoding error in the log" || fail "D3: in the log: $(tr '\n' ';' <<< "$errs")"
                else
                    fail "D3: $(mine | grep -a '^gfx codec avc420' | tail -1)"
                fi
            fi
        fi
        [ -n "$CONN" ] && end_session
        # H.264 off in the file: the client's capabilities say so (8.1 without AVC420; 10.x
        # with AVC disabled), and the server may not send it. "rustytsc h264:i:0" alone
        # turns AVC444 off too, since FreeRDP disables AVC on the 10.x sets only with
        # AVC444 off (issue #32); with AVC444 off as well in the file, the control.
        session D3b "screen mode id:i:1" "rustytsc h264:i:0"
        if connected && gfx_up; then
            if mine | grep -aq "^graphics: version .* confirmed .*AVC420 no$"; then
                pass "D3b: H.264 off in the file: $(mine | grep -aoE '^graphics: version .*' | sed 's/^graphics: //')"
                cmd "gfx codec avc420" "gfx codec avc420: not allowed by the client's capabilities$" && pass "D3b: AVC420 refused at the server"
            else
                fail "D3b: H.264 off in the file: $(mine | grep -a '^graphics: the client advertises ') / $(mine | grep -a 'confirmed')"
            fi
        fi
        [ -n "$CONN" ] && end_session
        session D3c "screen mode id:i:1" "rustytsc h264:i:0" "rustytsc avc444:i:0"
        if connected && gfx_up; then
            mine | grep -aq "^graphics: version .* confirmed .*AVC420 no$" && pass "D3c (control): H.264 and AVC444 off: $(mine | grep -aoE '^graphics: version .*' | sed 's/^graphics: //')" \
                || fail "D3c (control): $(mine | grep -a 'confirmed')"
            cmd "gfx codec avc420" "gfx codec avc420: not allowed by the client's capabilities$" && pass "D3c (control): AVC420 refused at the server"
        fi
        [ -n "$CONN" ] && end_session
        # AVC444 off alone: AVC420 stays, and nothing newer than 8.1 is offered, since a
        # 10.x set would let the server send AVC444 (FreeRDP offers them from 3.34 on).
        session D3d "screen mode id:i:1" "rustytsc avc444:i:0"
        if connected && gfx_up; then
            if mine | grep -aq "^graphics: version 8\.1 confirmed .*AVC420 yes" && ! mine | grep -a "^graphics: the client advertises " | grep -aq "10\."; then
                pass "D3d: AVC444 off in the file: $(mine | grep -aoE '^graphics: version .*' | sed 's/^graphics: //')"
            else
                fail "D3d: AVC444 off in the file: $(mine | grep -a '^graphics: the client advertises ') / $(mine | grep -a 'confirmed')"
            fi
        fi
        [ -n "$CONN" ] && end_session
    fi
fi

# --- D10: the GPU's decoder fails mid-stream ----------------------------------------------
# d10 ID: a session whose decoder fails some seconds into a play. Sets M, the log's mark
# before the play.
d10() {
    SESSION_ARGS="--test-fd=4,5 --test-decoder-fail" session "$1" "screen mode id:i:1" "autoreconnection enabled:i:1"
    connected && gfx_up resize && cmd "gfx codec avc420" "gfx codec avc420$" || return 1
}
d10_fails() {
    M=$(mark "$LOG")
    cmd "gfx play $1 60" "gfx play $1 60: playing" || return 1
    log_wait "$M" "^H.264 on the GPU .* failed \(made to, for a test\); decoding in software" 20 || { fail "$CASE: the decoder wasn't made to fail"; return 1; }
    T0=$(now_ms)
    log_wait "$M" "^graphics: asking the server to start the graphics anew" 2 && pass "$CASE: the decoder failed; the client asks for the graphics anew" \
        || { fail "$CASE: $(since "$LOG" "$M" | grep -aE 'H.264|graphics:' | tail -3 | tr '\n' ';')"; return 1; }
}
if want D10; then
    if [ -z "$GPU" ] || [ -z "$H264" ] || ! grep -aqE "capability decode-(cuda|vaapi): yes" "$W/capabilities.txt"; then
        skip "D10 (no GPU that decodes H.264 here, or rt-server without libavcodec)"
    else
        if d10 D10 && d10_fails 12; then
            if srv_wait "^graphics: advertised again: starting anew" 2 && srv_wait "^graphics: play done" 15; then
                pass "D10: the server started the graphics anew"
                same "D10: after the play the window is the server's picture (within 24, 99 %)" after 0 0 "${D%x*}" "${D#*x}" 24 0.99
                gfx "image 100 100 320 192 3" && same "D10: H.264 goes on on the new surface" image 0 0 "${D%x*}" "${D#*x}" 24 0.99
                since "$LOG" "$M" | grep -aqE "drawing? the desktop afresh|connecting again" && fail "D10: asked further, though the picture was back" || pass "D10: nothing more was asked for"
            else
                fail "D10: $(mine | grep -a graphics | tail -3 | tr '\n' ';')"
            fi
        fi
        [ -n "$CONN" ] && end_session
        if d10 D10b && cmd "gfx caps ignore" "gfx caps ignore$" && d10_fails 25; then
            old=$CONN
            if log_wait "$M" "^reconnected" 15; then
                pass "D10b: no answer: connected again after $(( $(now_ms) - T0 )) ms"
                since "$LOG" "$M" | grep -aq "draw the desktop afresh" && pass "D10b: the desktop asked for afresh first" || fail "D10b: no fresh desktop asked for"
                CONN=$(srv | grep -aoE '^rt-server: connection [0-9]+: from ' | tail -1 | grep -oE '[0-9]+')
                [ "$CONN" != "$old" ] && gfx_up && same "D10b: the new connection's desktop shows" again
            else
                fail "D10b: not connected again: $(since "$LOG" "$M" | grep -aE 'H.264|graphics:|econnect' | tail -4 | tr '\n' ';')"
            fi
        fi
        [ -n "$CONN" ] && end_session
    fi
fi

# --- D12: a graphics message that can't be followed ----------------------------------------
# FreeRDP closes the graphics channel then and goes on without: the picture would stand
# still for good. Connected again once; the second time soon after, the session ends and
# says so. With the GPU, and with FreeRDP's own drawing (review 2026-12-26 #30).
d12() {
    local old
    SESSION_ARGS="--test-fd=4,5 $2" session "$1" "screen mode id:i:1" "autoreconnection enabled:i:1"
    connected && gfx_up resize || return 1
    M=$(mark "$LOG"); old=$CONN; T0=$(now_ms)
    cmd "gfx bad" "gfx bad (sent|failed)" || return 1
    if ! log_wait "$M" "^reconnected" 15; then
        fail "$CASE: not connected again: $(since "$LOG" "$M" | grep -aE 'graphics:|econnect' | tail -4 | tr '\n' ';')"
        return 1
    fi
    pass "$CASE: connected again after $(( $(now_ms) - T0 )) ms"
    CONN=$(srv | grep -aoE '^rt-server: connection [0-9]+: from ' | tail -1 | grep -oE '[0-9]+')
    [ "$CONN" != "$old" ] && gfx_up && same "$CASE: the new connection's desktop shows" again || { fail "$CASE: no new picture"; return 1; }
    cmd "gfx bad" "gfx bad (sent|failed)" || return 1
    if rt_wait "$LOG" "the picture stopped" 10; then pass "$CASE: the second time it ends, and says why"; else fail "$CASE: $(tail -3 "$LOG" | tr '\n' ';')"; return 1; fi
    for _ in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.1; done
    if kill -0 "$SPID" 2> /dev/null; then fail "$CASE: still running 5 s later"; return 1; fi
    wait "$SPID" && fail "$CASE: it ended with 0" || pass "$CASE: with a status that says it failed"
    has panicked && fail "$CASE: a panic ($(grep -a -m1 panicked "$LOG"))"
    CONN=
}
if want D12; then
    if [ -n "$GPU" ]; then d12 D12 "" || stop_session; else required SMOKE_REQUIRE_GPU D12 "$NO_GPU"; fi
    d12 D12-shm --renderer=shm || stop_session
fi

# --- D13: HEVC is offered by our own capability alone ----------------------------------------
if want D13; then
    if [ -z "$GPU" ]; then
        skip "D13 ($NO_GPU)"
    else
        offers() { mine | grep -a '^graphics: the client advertises ' | tail -1; }
        session D13 "screen mode id:i:1" "rustytsc hevc:i:1"
        if connected && gfx_up resize; then
            if grep -q ' 11\.[1-5] ' <<< "$(offers)"; then
                fail "D13: one of Microsoft's versions is offered: $(offers)"
            elif grep -q "rustytsc's own (flags 0x[0-9a-f]*4[0-9a-f][0-9a-f])" <<< "$(offers)"; then
                pass "D13: HEVC is offered by our own capability alone: $(offers | grep -o "rustytsc's own ([^)]*)")"
                srv_wait "^graphics: version 10\.7 confirmed" 2 && pass "D13: a server that doesn't know it takes 10.7" || fail "D13: $(mine | grep -a confirmed)"
                same "D13: and its desktop shows" hevc
            else
                skip "D13 (no GPU that decodes HEVC here)"
            fi
        fi
        [ -n "$CONN" ] && end_session
        session D13b "screen mode id:i:1"
        if connected && gfx_up; then
            grep -qE " 11\.[1-5] |rustytsc's own" <<< "$(offers)" && fail "D13 (control): HEVC off: $(offers)" || pass "D13 (control): HEVC off: nothing of it is offered"
        fi
        [ -n "$CONN" ] && end_session
    fi
fi

# --- D6: frame pacing ---------------------------------------------------------------------
# play_lines MARK: the play's lines after the server's log's MARK (of the connection).
play_lines() { since "$W/rt-server.log" "$1" | grep -a "^rt-server: connection $CONN: graphics: play" | sed "s/^rt-server: connection $CONN: graphics: //"; }
# unpaced LINES: the seconds' lines (play: S s: X frames sent, Y acknowledged, K in flight
# (at most M), H held) with more than 3 in flight (a frame's way there and back at 30 a
# second: 1 or 2; the server holds at 4), any held, or acknowledged short of sent by more
# than 2; "no play lines" with none. The play's first second may reach 4 in flight
# and hold there: its first frames are the slowest to draw (CI draws in software).
unpaced() {
    grep -aqE '^play: [0-9]+ s: ' <<< "$1" || { echo "no play lines"; return; }
    grep -aE '^play: [0-9]+ s: ' <<< "$1" | awk '{ s=$4; a=$7; m=$14; sub(/\),?/, "", m); h=$15
        if ((m + 0 > 3 && !($2 == 1 && m + 0 <= 4)) || (h + 0 > 0 && $2 != 1) || a + 2 < s) print }' | head -2
}
# paced WHAT LINES: none unpaced.
paced() {
    local bad
    bad=$(unpaced "$2")
    if [ -z "$bad" ]; then
        pass "$1 ($(grep -aE '^play: [0-9]+ s: ' <<< "$2" | awk '{ s+=$4; a+=$7 } END { print s " sent, " a " acknowledged" }'), at most $(grep -aoE 'at most [0-9]+' <<< "$2" | sort -k3 -n | tail -1 | grep -oE '[0-9]+') in flight)"
        return 0
    fi
    fail "$1: ${bad:-no play lines}"; return 1
}
if want D6; then
    if [ -z "$GPU" ]; then
        required SMOKE_REQUIRE_GPU D6 "$NO_GPU"
    else
        # No Display Control: the window's changes bring no resize (and no new desktop)
        # during the play; the desktop the output's size, as the window is when tiled.
        SESSION_ARGS="--debug=stats --decoder=software" session D6 "screen mode id:i:1" "dynamic resolution:i:0" \
            "desktopwidth:i:$SWAY_W" "desktopheight:i:$SWAY_H"
        if connected && gfx_up; then
            codec=planar
            if [ -n "$H264" ] && mine | grep -aq "AVC420 yes$"; then codec=avc420
            else required SMOKE_REQUIRE_H264 "D6: H.264" "no H.264 here: planar frames instead"; fi
            cmd "gfx codec $codec" "gfx codec $codec$"
            lm=$(mark "$LOG") lh= la=
            m0=$(mark "$W/rt-server.log")
            if cmd "gfx play 34 30" "gfx play 34 30: playing"; then
                sleep 6
                paced "D6: 30 frames a second, shown and acknowledged" "$(play_lines "$m0")"
                # Hidden for 5 s (sway's scratchpad: off every output): the client tells the
                # server (Suppress Output), which stops drawing; shown again, it says so and
                # the server draws again at once.
                mh=$(mark "$W/rt-server.log")
                t0=$(now_ms)
                swaymsg "[app_id=\"$APP_ID\"] move scratchpad" > /dev/null
                sleep 0.5
                wins_out "$APP_ID" | grep -q '^__i3' && pass "D6: the window hidden (in the scratchpad)" || fail "D6: not hidden: $(wins_out "$APP_ID")"
                off=
                for i in $(seq 40); do
                    since "$W/rt-server.log" "$mh" | grep -aq "^rt-server: connection $CONN: suppress-output allow=0" && { off=$(( $(now_ms) - t0 )); break; }
                    sleep 0.05
                done
                [ -n "$off" ] && [ "$off" -le 1500 ] && pass "D6: hidden: display updates suppressed after $off ms" \
                    || fail "D6: hidden, and ${off:+Suppress Output only after $off ms}${off:-no Suppress Output 2.5 s after}"
                sleep $(( 5 - (off + 500) / 1000 > 1 ? 5 - (off + 500) / 1000 : 1 ))
                mr=$(mark "$W/rt-server.log")
                hidden=$(since "$W/rt-server.log" "$mh" | grep -a "^rt-server: connection $CONN: graphics: play" | sed "s/^rt-server: connection $CONN: graphics: //")
                drawn=$(grep -aE '^play: [0-9]+ s: ' <<< "$hidden" | tail -n +3 | awk '{ s += $4 } END { print s + 0 }')
                grep -aq "display updates off: not drawing" <<< "$hidden" && [ "$drawn" -eq 0 ] \
                    && pass "D6: the server stopped drawing while hidden" || fail "D6: while hidden: $drawn frames sent: $(tr '\n' ';' <<< "$hidden")"
                t0=$(now_ms)
                swaymsg "[app_id=\"$APP_ID\"] scratchpad show" > /dev/null
                back=
                for i in $(seq 40); do
                    play_lines "$mr" | grep -aq "drawing again after" && since "$W/rt-server.log" "$mr" | grep -aq "^rt-server: connection $CONN: suppress-output allow=1" \
                        && { back=$(( $(now_ms) - t0 )); break; }
                    sleep 0.05
                done
                [ -n "$back" ] && [ "$back" -le 1000 ] && pass "D6: shown again: display updates allowed, the server drawing $back ms after" \
                    || fail "D6: shown again, and ${back:+drawing only $back ms after}${back:-not drawing 2 s after}: $(play_lines "$mr" | tr '\n' ';')"
                wins_out "$APP_ID" | grep -q '^HEADLESS' && pass "D6: the window shown again" || fail "D6: not shown again: $(wins_out "$APP_ID")"
                sleep 3
                ma=$(mark "$W/rt-server.log")
                sleep 2
                paced "D6: after the restore, no backlog" "$(since "$W/rt-server.log" "$ma" | grep -a "^rt-server: connection $CONN: graphics: play" | sed "s/^rt-server: connection $CONN: graphics: //")"
                # A server that ignores Suppress Output (or lacks it): hidden, the client
                # acknowledges a frame every 500 ms, so the server, holding at 4 in flight,
                # slows to about 2 a second (not 30, and not stopped), and catches up at once
                # when shown again.
                if cmd "gfx suppress ignore" "gfx suppress ignore$"; then
                    # The session's queues hold 4 unacknowledged here by design: left out
                    # of their check below (from lh to la).
                    lh=$(mark "$LOG")
                    mh=$(mark "$W/rt-server.log")
                    swaymsg "[app_id=\"$APP_ID\"] move scratchpad" > /dev/null
                    sleep 5
                    mr=$(mark "$W/rt-server.log")
                    hidden=$(since "$W/rt-server.log" "$mh" | grep -a "^rt-server: connection $CONN: graphics: play" | sed "s/^rt-server: connection $CONN: graphics: //")
                    rates=$(grep -aE '^play: [0-9]+ s: ' <<< "$hidden" | tail -n +3 | awk '{ printf "%s ", $4 }')
                    slow=$(awk '{ ok = NF >= 2; for (i = 1; i <= NF; i++) if ($i < 1 || $i > 4) ok = 0; print ok }' <<< "$rates")
                    [ "$slow" = 1 ] && grep -aq "holding" <<< "$hidden" \
                        && pass "D6: hidden, Suppress Output ignored: the server slowed to ${rates% } frames a second (held at 4 in flight)" \
                        || fail "D6: hidden, Suppress Output ignored: frames a second ${rates:-none}: $(tr '\n' ';' <<< "$hidden")"
                    t0=$(now_ms)
                    swaymsg "[app_id=\"$APP_ID\"] scratchpad show" > /dev/null
                    back=
                    for i in $(seq 40); do
                        play_lines "$mr" | grep -aq "going on after" && { back=$(( $(now_ms) - t0 )); break; }
                        sleep 0.05
                    done
                    [ -n "$back" ] && [ "$back" -le 1000 ] && pass "D6: shown again: the server going on $back ms after" \
                        || fail "D6: shown again, and ${back:+going on only $back ms after}${back:-still held 2 s after}: $(play_lines "$mr" | tr '\n' ';')"
                    sleep 2
                    ma=$(mark "$W/rt-server.log")
                    la=$(mark "$LOG")
                    sleep 2
                    paced "D6: after that restore, no backlog" "$(since "$W/rt-server.log" "$ma" | grep -a "^rt-server: connection $CONN: graphics: play" | sed "s/^rt-server: connection $CONN: graphics: //")"
                    cmd "gfx suppress honour" "gfx suppress honour$"
                fi
                srv_wait "^graphics: play done: " 15
                done_line=$(mine | grep -a "^graphics: play done: " | tail -1)
                read -r sent acked < <(sed -E 's/.*: ([0-9]+) frames in .* s, ([0-9]+) acknowledged.*/\1 \2/' <<< "$done_line")
                [ -n "${sent:-}" ] && [ "${acked:-0}" -ge $(( sent - 2 )) ] && [ "$sent" -ge 400 ] \
                    && pass "D6: $done_line" || fail "D6: ${done_line:-no 'play done'}"
                # Tiled again (the scratchpad left it floating): the last frame is what shows,
                # nothing stale from before the window was hidden.
                swaymsg "[app_id=\"$APP_ID\"] floating disable" > /dev/null
                sleep 1
                same "D6: the play's last frame shows, whole (within 24)" final 0 0 "${D%x*}" "${D#*x}" 24 0.995
                # The session's own queues (--debug=stats): frames waiting to be drawn, and
                # drawn but not acknowledged, near 0 in every perf line of the play (but while
                # hidden from a server ignoring Suppress Output, which holds them at 4).
                if [ -n "${lh:-}" ] && [ -n "${la:-}" ]; then
                    perf_from() { sed -n "$(( lm + 1 )),${lh}p" "$LOG"; since "$LOG" "$la"; }
                else
                    perf_from() { since "$LOG" "$lm"; }
                fi
                perf=$(perf_from | grep -aoE 'perf: .*waiting [0-9]+, unacknowledged [0-9]+' | grep -oE 'waiting [0-9]+, unacknowledged [0-9]+')
                worst=$(grep -oE '[0-9]+' <<< "$perf" | sort -n | tail -1)
                if [ -n "$perf" ] && [ "${worst:-9}" -le 2 ]; then
                    pass "D6: the session's queues near 0 in its $(grep -c . <<< "$perf") perf lines (at most $worst)"
                else
                    fail "D6: the session's queues: $(tr '\n' ';' <<< "${perf:-no perf lines}")"
                fi
                # The control: the server ignoring acknowledgements: it holds after 4 in
                # flight, and the same check sees it.
                if cmd "gfx acks ignore" "gfx acks ignore$"; then
                    m1=$(mark "$W/rt-server.log")
                    cmd "gfx play 3 30" "gfx play 3 30: playing"
                    for i in $(seq 80); do play_lines "$m1" | grep -aq "^play done" && break; sleep 0.1; done
                    lines=$(play_lines "$m1")
                    bad=$(unpaced "$lines")
                    if grep -aq "holding: 4 frames in flight" <<< "$lines" && [ -n "$bad" ] && [ "$bad" != "no play lines" ]; then
                        pass "D6b (control): acknowledgements ignored: the server holds, and the check sees it ($(head -1 <<< "$bad"))"
                    else
                        fail "D6b (control): $(tr '\n' ';' <<< "$lines")"
                    fi
                    cmd "gfx acks count" "gfx acks count$"
                fi
            fi
        fi
        [ -n "$CONN" ] && end_session
    fi
fi

# --- H4: the system FreeRDP build -----------------------------------------------------------
if want H4; then
    if [ ! -x "$SYS_BIN/rustytsc-session" ]; then
        required SMOKE_REQUIRE_SYSTEM H4 "no system build at $SYS_BIN (CARGO_TARGET_DIR=${TARGET%/}-system scripts/cargo.sh build -p rustytsc-session --features system)"
    elif [ -z "$GPU" ]; then
        required SMOKE_REQUIRE_GPU H4 "$NO_GPU"
    else
        sys=$(ldd "$SYS_BIN/rustytsc-session" | grep -E 'libfreerdp3\.so' | awk '{ print $3 }')
        own=$(ldd "$BIN/rustytsc-session" | grep -E 'libfreerdp3\.so' | awk '{ print $3 }')
        if [ -n "$sys" ] && [[ $sys != "$HOME"* ]] && [[ $sys != *target* ]]; then
            pass "H4: the system build links the system's libfreerdp3 ($sys)"
        else
            fail "H4: the system build's libfreerdp3: ${sys:-not found} ($(ldd "$SYS_BIN/rustytsc-session" | grep -i freerdp | tr '\n' ';'))"
        fi
        # The control: the same check on the vendored build sees its own copy.
        [ -n "$own" ] && [ "$own" != "$sys" ] && [[ $own == *target* || $own == "$HOME"* ]] \
            && pass "H4 (control): the vendored build's libfreerdp3 is its own ($own)" || fail "H4 (control): the vendored build's libfreerdp3: ${own:-not found}"
        SESSION_BIN=$SYS_BIN a1_case H4-A1
        SESSION_BIN=$SYS_BIN d1_case H4-D1
    fi
fi

if [ "$KEEP" = --keep ]; then
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY, rt-server on $RT_HOST, logs in $W"
    kill "$WATCHDOG" 2> /dev/null
else
    stop
fi
[ $FAILED = 0 ] && echo "all passed (logs in $W)" || echo "some failed (logs in $W)"
exit $FAILED
