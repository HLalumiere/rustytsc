#!/usr/bin/env bash
# What "rustytsc guided colour" gains in a session: H.264's halved colours made full size
# with the brightness as a guide, on the GPU, against the plain way.
#
# scripts/compare-chroma.sh measured the filter on the processor, on a picture's planes.
# This shows the same picture (tests/compare/picture.sh: a fractal, smooth colours, and
# coloured text on coloured grounds) to real sessions as real H.264, on a desktop of
# their own (tests/smoke/headless-env.sh: a headless sway, nothing of yours), takes a
# picture of the output and holds it against the picture that was sent
# (tests/compare/chroma.c):
#
# - VNC's Open H.264: the picture's planes through x264 as a film, played by the strict
#   test server (crates/rfb/examples/film.rs). Once with the colour samples where H.264
#   has them unless told (on the left pixel of their two), which is where a session
#   takes them to be, and once in the middle of their four pixels (the mean of two by
#   two, as many screen grabbers make them): a session then reads them a quarter of a
#   sample off, guided or not.
# - RDP's AVC420: the picture through tests/testserver's rt-server ("gfx picture", its
#   colours FreeRDP's sums, the mean of two by two, x264 again) over the graphics
#   pipeline.
#
# Each with the setting off and on, at several strengths of the codec; VNC's also without
# a GPU (--renderer=shm), where the same sums run on the processor. Before any figure
# counts, the picture a session shows with the setting on is held against the one
# chroma.c makes of the same planes on the processor, pixel for pixel: VNC's from the
# planes ffmpeg decodes of the film, RDP's from a stream that loses nothing (x264's
# quantizer 0), whose planes are the ones chroma.c makes itself. And --debug=frames says
# how long the GPU took over a picture's colours (its draw alone, finished before and
# after): the median here, also for a 3840x2160 picture.
#
#   scripts/compare-guided.sh [--keep]
#
# Build first: scripts/cargo.sh build -p rustytsc-session -p rfb --bins --examples;
# rt-server builds itself (scripts/test-server.sh, with libavcodec and libx264). Needs
# sway, grim, gcc, python3, openssl and ffmpeg with libx264. The table goes to
# local/compare/DATE-guided (not committed), or to COMPARE_OUT; logs and pictures to
# /tmp/rt-guided (SMOKE_DIR). The servers listen on 127.0.0.1:33910 (RT_PORT) and :33911
# (FILM_PORT). Three minutes. Status 1 when a session's picture isn't the processor's.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-guided}
OUT=${COMPARE_OUT:-$ROOT/local/compare/$(date +%Y-%m-%d_%H%M%S)-guided}
APP_ID=io.github.hlalumiere.rustytsc
FAILED=0
source "$ROOT/tests/smoke/headless-sway.sh"
RT_PORT=${RT_PORT:-33910}
source "$ROOT/tests/smoke/rt-server.sh"
source "$ROOT/tests/compare/picture.sh"
FILM_PORT=${FILM_PORT:-33911}
PASSWORD=guided123
KEY="rustytsc guided colour:i:1"
PW=1280 PH=720

fail() { echo "FAIL: $*"; FAILED=1; }
for tool in swaymsg grim python3 openssl gcc stdbuf ffmpeg; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done
ffmpeg -hide_banner -encoders 2> /dev/null | grep -q libx264 || { echo "ffmpeg has no libx264"; exit 2; }
for bin in rustytsc-session examples/film; do
    [ -x "$BIN/$bin" ] || { echo "$BIN/$bin is missing: scripts/cargo.sh build -p rustytsc-session -p rfb --bins --examples"; exit 2; }
done

SESSIONS="^$BIN/rustytsc-session "
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "$SESSIONS"
    smoke_kill KILL "$SESSIONS"
    [ -n "${FILM_PID:-}" ] && kill "$FILM_PID" 2> /dev/null
    rt_stop_server
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the sessions, the servers and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
mkdir -p "$OUT" || exit 2
rt_build_server || exit 2
gcc -O2 -Wall -o "$W/chroma" "$ROOT/tests/compare/chroma.c" -lm || exit 2
CHROMA=$W/chroma
chroma_picture "$W" || { echo "no picture"; exit 2; }
PICTURE=$W/picture.ppm
# A session's window is as large as its desktop, which is shown pixel for pixel.
smoke_start_sway <<< "for_window [app_id=\"$APP_ID\"] floating enable" || { stop; exit 2; }
smoke_watchdog 900
RT_LIFETIME=960
"$BIN/rustytsc-session" --capabilities < /dev/null > "$W/capabilities.txt" 2>&1
RENDERER=$(grep -a 'capability gpu' "$W/capabilities.txt" | sed 's/^capability gpu: //')
echo "renderer: $RENDERER"
grep -aq "capability gpu: yes" "$W/capabilities.txt" || { echo "no GPU for a session here: nothing to measure"; stop; exit 2; }

# The session's windows, one a line: "X Y W H".
cat > "$W/wins.py" << 'PY'
import json, sys
def walk(n):
    if n.get("app_id") == sys.argv[1]:
        r, w = n["rect"], n["window_rect"]
        print(r["x"] + w["x"], r["y"] + w["y"], w["width"], w["height"])
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))
PY
wins() { swaymsg -t get_tree | python3 "$W/wins.py" "$APP_ID"; }
# log_wait ERE SECS: a line of the session's log matches.
log_wait() {
    local i
    for i in $(seq $(( $2 * 10 ))); do grep -aqE -- "$1" "$LOG" 2> /dev/null && return 0; sleep 0.1; done
    return 1
}
# up NAME: the session writing $LOG signs in and has its one window.
up() {
    local i
    if ! log_wait "signed in to the remote computer|^Connection failed|panicked" 40 || ! grep -aq "signed in to the remote computer" "$LOG"; then
        fail "$1: no sign-in: $(tail -2 "$LOG" | tr '\n' ';')"; return 1
    fi
    for i in $(seq 50); do [ "$(wins | wc -l)" = 1 ] && return 0; sleep 0.2; done
    fail "$1: no window"; return 1
}
# end_session: the window closed as its button does; the session ends.
end_session() {
    local i
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
    for i in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
    kill -0 "$SPID" 2> /dev/null && { smoke_kill TERM "$SESSIONS"; sleep 1; smoke_kill KILL "$SESSIONS"; }
    wait "$SPID" 2> /dev/null
    grep -aq panicked "$LOG" && fail "$(basename "$LOG" .log): a panic ($(grep -a -m1 panicked "$LOG"))"
}
# shot NAME: a picture of the output, and where the window's content begins on it (WX,
# WY), once the window is the picture's size or larger.
shot() {
    read -r WX WY WW WH <<< "$(wins)"
    [ "${WW:-0}" -ge "$PW" ] && [ "${WH:-0}" -ge "$PH" ] || { fail "$1: the window is ${WW:-?}x${WH:-?}, smaller than the picture"; return 1; }
    sleep 0.7
    grim -t ppm -o HEADLESS-1 "$W/$1.ppm"
}
# gpu_us: the median of the times the session's log gives for a picture's colours of
# SIZE (microseconds), and how many there were; "-" without any.
gpu_us() {
    grep -aoE "frames: colours of $1 made in [0-9]+ us" "$LOG" | grep -oE '[0-9]+ us' | grep -oE '[0-9]+' | sort -n |
        awk '{ v[NR] = $1 } END { if (NR) printf "%d us (%d)", v[int((NR + 1) / 2)], NR; else printf "-" }'
}
# row STREAM HOW NAME TIME: a line of the table from the picture NAME.ppm.
row() {
    local line
    line=$("$CHROMA" shown "$PICTURE" "$W/$3.ppm" "$WX" "$WY" "$1" "$2") || { fail "$3: no figures"; return 1; }
    printf '%s|%s\n' "$line" "$4" >> "$W/lines.txt"
}
# exact WHAT NAME PLANES WAY KIND: the session's picture NAME.ppm is the one chroma.c
# makes of PLANES in that way, within a rounding (1 of 255, a pixel in a thousand 2).
exact() {
    local got worst off
    "$CHROMA" render "$3" "$PW" "$PH" "$4" "$W/$2-processor.ppm" "$5" || { fail "$1: nothing rendered"; return 1; }
    got=$("$CHROMA" same "$W/$2-processor.ppm" "$W/$2.ppm" "$WX" "$WY") || { fail "$1: no comparison"; return 1; }
    worst=${got#worst=}; worst=${worst%% *}; off=${got#*off=}
    if [ "$worst" -le 2 ] && awk "BEGIN { exit !($off <= 0.1) }"; then
        echo "- $1: the same picture (at most $worst of 255 apart; $off % of the pixels more than 1)" >> "$W/checks.txt"
    else
        echo "- $1: NOT the same picture (up to $worst of 255 apart; $off % of the pixels more than 1)" >> "$W/checks.txt"
        fail "$1: up to $worst of 255 from the processor's picture, $off % of the pixels more than 1"
    fi
}
: > "$W/lines.txt"
: > "$W/checks.txt"

# --- VNC: the picture as a film of H.264 ---------------------------------------------------
# film NAME KIND CRF [SCALE FRAMES]: NAME.h264, six frames (or FRAMES) of the picture (its planes made as
# KIND says, tests/compare/chroma.c), and NAME.yuv, what a decoder makes of them.
film() {
    local name=$1 kind=$2 crf=$3 size="${PW}x$PH"
    "$CHROMA" split "$PICTURE" "$W/$name-planes.yuv" "$kind" || return 1
    ffmpeg -loglevel error -y -f rawvideo -pix_fmt yuvj420p -s "$size" -r 10 -stream_loop -1 -i "$W/$name-planes.yuv" -frames:v "${5:-6}" ${4:+-vf "scale=$4:flags=neighbor"} \
        -color_range pc -colorspace smpte170m -c:v libx264 -profile:v high -preset medium -crf "$crf" -x264-params "aud=1:keyint=250:bframes=0" -f h264 "$W/$name.h264" || return 1
    ffmpeg -loglevel error -y -i "$W/$name.h264" -f rawvideo -pix_fmt yuvj420p "$W/$name.yuv"
}
# vnc_session NAME FILM SIZE [ARG...]: a session on the film's server, until it has drawn
# every update of the film. Sets SPID and LOG.
vnc_session() {
    local name=$1 film=$2 size=$3 i drawn updates
    shift 3
    LOG=$W/$name.log
    updates=$(sed -n 's/.* in \([0-9]*\) updates$/\1/p' "$W/$film.log")
    setsid timeout 120 "$BIN/rustytsc-session" "$W/$name.rustytsc" --trust-file --credentials-fd=9 --decoder=software --debug=frames "$@" \
        9< <(printf 'vnc\n%s\n' "$PASSWORD") < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    up "$name" || return 1
    for i in $(seq 100); do
        drawn=$(grep -acE "frames: .*(planes|upload) #0 $size" "$LOG")
        [ "$drawn" -ge "${updates:-4}" ] && return 0
        sleep 0.2
    done
    fail "$name: $drawn of the film's ${updates:-4} updates drawn"
    return 1
}
# vnc STREAM NAME KIND CRF: the film made and played to a session with the setting off,
# one with it on, and one with it on and no GPU.
vnc() {
    local stream=$1 name=$2 kind=$3 crf=$4 how
    film "$name" "$kind" "$crf" || { fail "$name: no film"; return 1; }
    "$BIN/examples/film" "$FILM_PORT" "$PASSWORD" "${PW}x$PH" "0,0,${PW}x$PH" "$W/$name.h264" > "$W/$name.log" 2>&1 &
    FILM_PID=$!
    log_wait_file "$W/$name.log" "^listening" 5 || { fail "the server with the film $name didn't start: $(tail -1 "$W/$name.log")"; return 1; }
    stream+=", $(( $(stat -c %s "$W/$name.h264") / 6144 )) kB a frame (x264's crf $crf)"
    for how in off on shm; do
        printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\n' "$FILM_PORT" > "$W/$name-$how.rustytsc"
        [ $how = off ] || echo "$KEY" >> "$W/$name-$how.rustytsc"
        if vnc_session "$name-$how" "$name" "${PW}x$PH" $([ $how = shm ] && echo --renderer=shm) && shot "$name-$how"; then
            case $how in
                off) row "$stream" "off: between the samples (the GPU)" "$name-off" "$(gpu_us "${PW}x$PH")" ;;
                on)
                    row "$stream" "on: guided (the GPU)" "$name-on" "$(gpu_us "${PW}x$PH")"
                    exact "VNC, $kind, crf $crf, the GPU's guided picture against the processor's (chroma.c)" "$name-on" "$W/$name.yuv" guided left
                    ;;
                shm)
                    row "$stream" "on: guided (no GPU)" "$name-shm" "-"
                    exact "VNC, $kind, crf $crf, the guided picture without a GPU against chroma.c's" "$name-shm" "$W/$name.yuv" guided left
                    ;;
            esac
            [ $how = off ] && [ "$kind $crf" = "left 22" ] && exact "VNC, the plain picture against the processor's (the harness itself)" "$name-off" "$W/$name.yuv" bilinear left
        fi
        end_session
    done
    kill "$FILM_PID" 2> /dev/null
    wait "$FILM_PID" 2> /dev/null
    FILM_PID=
}
log_wait_file() {
    local i
    for i in $(seq $(( $3 * 10 ))); do grep -aqE -- "$2" "$1" 2> /dev/null && return 0; sleep 0.1; done
    return 1
}

vnc "VNC, samples on the left" vnc-left-14 left 14
vnc "VNC, samples on the left" vnc-left-22 left 22
vnc "VNC, samples on the left" vnc-left-30 left 30
vnc "VNC, samples in the middle (read as on the left)" vnc-middle-22 middle 22

# The GPU's time for a large picture: the film at 3840x2160 (its content enlarged; the
# window shows it made smaller, which the colours' pass doesn't know of).
if film vnc-large left 22 3840:2160 24; then
    "$BIN/examples/film" "$FILM_PORT" "$PASSWORD" 3840x2160 0,0,3840x2160 "$W/vnc-large.h264" > "$W/vnc-large.log" 2>&1 &
    FILM_PID=$!
    if log_wait_file "$W/vnc-large.log" "^listening" 5; then
        for how in off on; do
            printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\n' "$FILM_PORT" > "$W/vnc-large-$how.rustytsc"
            [ $how = off ] || echo "$KEY" >> "$W/vnc-large-$how.rustytsc"
            vnc_session "vnc-large-$how" vnc-large 3840x2160 && echo "- the GPU's time for the colours of a 3840x2160 picture (VNC), the setting $how: $(gpu_us 3840x2160)" >> "$W/checks.txt"
            end_session
        done
    else
        fail "the server with the large film didn't start"
    fi
    kill "$FILM_PID" 2> /dev/null
    wait "$FILM_PID" 2> /dev/null
    FILM_PID=
else
    fail "no large film"
fi

# --- RDP: the picture through rt-server's AVC420 -----------------------------------------
since() { tail -n +"$(( $2 + 1 ))" "$1"; }
mine() { since "$W/rt-server.log" "$SERVER_MARK" | grep -a "^rt-server: connection $CONN: " | sed "s/^rt-server: connection $CONN: //"; }
srv_wait() {
    local i
    for i in $(seq $(( $2 * 10 ))); do mine | grep -aqE -- "$1" && return 0; sleep 0.1; done
    return 1
}
cmd() { rt_command "@$CONN $1" "^rt-server: connection $CONN: $2" > /dev/null || { fail "$CASE: no answer to '$1'"; return 1; }; }
# sent LINE: a drawing command sent and its frame acknowledged.
sent() {
    local f
    cmd "gfx $1" "gfx $1 (sent|failed)" || return 1
    f=$(mine | grep -aE "^gfx $1 (sent|failed)" | tail -1)
    [[ $f == *" sent "* ]] || { fail "$CASE: 'gfx $1': $f"; return 1; }
    f=$(grep -oE 'frame [0-9]+' <<< "$f" | grep -oE '[0-9]+')
    srv_wait "^graphics: frame $f acknowledged" 10 || { fail "$CASE: frame $f ('gfx $1') not acknowledged"; return 1; }
}
# rdp_session NAME QP [LINE...]: a session on rt-server with a desktop of the picture's
# size, the picture on it as AVC420 at that quantizer, five times (for the GPU's times).
rdp_session() {
    local qp=$2 i
    CASE=$1
    LOG=$W/$1.log
    shift 2
    CONN=
    rt_rdp "$W/$CASE.rdp" "screen mode id:i:1" "desktopwidth:i:$PW" "desktopheight:i:$PH" "$@"
    SERVER_MARK=$(wc -l < "$W/rt-server.log")
    "$BIN/rustytsc-session" "$W/$CASE.rdp" --trust-file --cert-fingerprint="$RT_FP" --decoder=software --debug=frames \
        --credentials-fd=9 9< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    up "$CASE" || return 1
    CONN=$(since "$W/rt-server.log" "$SERVER_MARK" | grep -aoE '^rt-server: connection [0-9]+: from ' | tail -1 | grep -oE '[0-9]+')
    [ -n "$CONN" ] || { fail "$CASE: no connection at the server"; return 1; }
    srv_wait "^graphics: version .* confirmed .*AVC420 yes" 15 || { fail "$CASE: no graphics pipeline with AVC420: $(mine | grep -a graphics | tr '\n' ';')"; return 1; }
    srv_wait "^graphics: desktop [0-9]+x[0-9]+ on surface" 10 || { fail "$CASE: no desktop drawn"; return 1; }
    sleep 1
    cmd "gfx qp $qp" "gfx qp $qp$" && cmd "gfx codec avc420" "gfx codec avc420$" || return 1
    sent "picture $PICTURE" || return 1
    for i in 1 2 3 4; do sent redraw || return 1; done
}
rdp() {
    local qp=$1 stream how extra
    stream="RDP's AVC420, the mean of two by two (x264's quantizer $qp)"
    for how in off on; do
        extra=()
        [ $how = on ] && extra=("$KEY")
        if rdp_session "rdp-$qp-$how" "$qp" "${extra[@]}" && shot "rdp-$qp-$how"; then
            if [ $how = off ]; then
                row "$stream" "off: each sample for its four pixels (the GPU)" "rdp-$qp-off" "$(gpu_us "${PW}x$PH")"
                [ "$qp" = 0 ] && exact "RDP, nothing lost, the plain picture against the processor's (the harness itself)" "rdp-0-off" "$W/rdp-planes.yuv" nearest rdp
            else
                row "$stream" "on: guided (the GPU)" "rdp-$qp-on" "$(gpu_us "${PW}x$PH")"
                [ "$qp" = 0 ] && exact "RDP, nothing lost, the GPU's guided picture against the processor's (chroma.c)" "rdp-0-on" "$W/rdp-planes.yuv" guided rdp
            fi
        fi
        [ -n "${SPID:-}" ] && end_session
    done
}
if ldd "$RT_BIN" | grep -q libavcodec && rt_start_server --gfx; then
    "$CHROMA" split "$PICTURE" "$W/rdp-planes.yuv" rdp
    rdp 0
    rdp 16
    rdp 26
    rdp 34
    rt_stop_server
else
    fail "no rt-server with H.264 (libavcodec with libx264): RDP's AVC420 not measured"
fi

{
    echo "| The stream | \"rustytsc guided colour\" | Coloured text: PSNR | far off | Fractal: PSNR | far off | Smooth colours: PSNR | The GPU's time for the colours (pictures timed) |"
    echo "|---|---|---|---|---|---|---|---|"
    awk -F'|' '{ printf "| %s | %s | %s dB | %s %% | %s dB | %s %% | %s dB | %s |\n", ($1 == last ? "" : $1), $2, $7, $8, $3, $4, $5, $9; last = $1 }' "$W/lines.txt"
    echo
    echo "PSNR: over red, green and blue, a picture of the session's window against the picture that was sent; higher is nearer. \"Far off\": a pixel with a colour more than 24 of 255 from the picture's. ${PW}x$PH; $(date +%Y-%m-%d); $RENDERER; $(ffmpeg -version | head -1 | cut -d' ' -f1-3)."
    echo
    cat "$W/checks.txt"
} > "$OUT/summary.md"
cp "$PICTURE" "$W"/*.log "$OUT/" 2> /dev/null
cat "$OUT/summary.md"
echo
echo "the table and the logs: $OUT; the pictures: $W"
[ "$FAILED" = 0 ] || echo "FAILED: see the lines above"
exit "$FAILED"
