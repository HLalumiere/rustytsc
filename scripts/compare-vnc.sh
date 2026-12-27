#!/usr/bin/env bash
# rustytsc's VNC sessions measured beside other viewers: the same server, the same
# desktop, the same film, the same keys, one viewer after the other, with nobody at the
# keyboard. What the README and the wiki say VNC does better comes from here
# (docs/PROTOCOLS-PLAN.md, "Better is measured, not claimed").
#
#   scripts/compare-vnc.sh [--fetch] [--still [--jobs N]] [--seconds N] [--slow KBIT] [--viewers "NAME..."]
#
# The server is TigerVNC's Xvnc on this machine, 1280x720, with no sign-in (this
# machine only). The viewers run on a desktop of their own (a headless sway, as the
# smoke tests': nothing shows on yours), each with the settings it starts with:
#   rustytsc      the release build's rustytsc-session
#   rustytsc-jpeg the same with "Picture quality" on JPEG 8, which is what TigerVNC's
#                 viewer asks for: the two with the same pictures to decode
#   tigervnc      TigerVNC's vncviewer, an X program: on an Xwayland of its own, whose
#                 processor time is counted with the viewer's
#   remote-viewer virt-viewer's, which draws with gtk-vnc
#   remmina       Remmina, which draws with libvncclient
#   screen        no viewer: the film on the desktop itself, which is the most the
#                 measuring can show
#
# Each viewer gets four runs, a connection each:
#   video   a film over the whole desktop (a Mandelbrot zoom, 30 frames a second: every
#           pixel new in every frame), with a key now and then
#   text    a page of text scrolling by (exact, 30 frames a second)
#   quiet   nothing moves: the processor time of a session that waits, then keys
#   slow    the film again through a link of KBIT (10000: 10 Mbit/s), with keys
#
# --still measures the picture's error instead, in four other runs: a film (a Mandelbrot
# zoom with a panel of text in it, 12 seconds) that stops on its last frame, and how far
# the picture on the screen is then from the one the server has, 0.25, 1, 3 and 6
# seconds after the last frame showed:
#   still              from Xvnc
#   still-slow         from Xvnc through the slow link
#   still-x11vnc       from x11vnc serving the same display (it never sends a picture
#                      again by itself, where Xvnc does)
#   still-x11vnc-slow  from x11vnc through a slow link
# The server's picture is read off its X display (ffmpeg's x11grab), a viewer's off the
# output, where the viewer shows the desktop whole and at its own size; tests/compare/differ.c
# compares them, leaving out a box of 64x64 around the pointer. With --still the viewers
# are rustytsc, rustytsc-jpeg, rustytsc-jpeg-asis (the same with "Make a still picture
# exact" off: what the repair changes), tigervnc, remote-viewer and remmina.
# --jobs N (with --still alone) runs the viewers side by side, in N jobs with a server, a
# desktop and ports of their own each: no time is measured in these runs, so they don't
# disturb one another as the four above would (three minutes with --jobs 3, where one
# after the other takes twelve).
#
# What is measured, and how (tests/compare/watch.c reads the output's own frames):
#   - the film's frames that reach the screen: the film has its frame number drawn in a
#     corner, and each of the output's frames is read for it; so also the frames that
#     never showed, and the longest time the picture stood still;
#   - from a key to its picture: a window on the remote desktop changes colour at every
#     key (tests/compare/answer.c); the time from the key's press here to the first
#     frame of the output that has the new colour, exact to one frame (60 a second);
#   - the processor time of the viewer's processes over the run (/proc), as a share of
#     one core and for each frame shown; the compositor's beside it, since a viewer
#     that hands over whole pictures leaves work there;
#   - what the server sent (Xvnc's own count for the connection), as Mbit/s.
#
# --fetch gets the other viewers without installing anything and with no root: Ubuntu's
# packages (apt-get download, about 7 MB) unpacked under ~/.cache/rustytsc/viewers
# (RT_VIEWERS_DIR). A viewer installed on the machine is used before an unpacked one;
# one that is neither is left out. Remmina looks for its plugins in /usr/lib alone: the
# unpacked copy is given the folder it is in (the path in a copy of the program).
#
# COMPARE_SESSION_ARGS adds arguments to rustytsc-session's (--debug=vnc for its trace; none
# with a space in it), COMPARE_QUALITY is the JPEG quality of the rustytsc-jpeg row (8),
# COMPARE_ENCODING is the encoding rustytsc asks for first (tight, zrle, hextile, raw),
# COMPARE_COMPRESSION the compression level it asks for (0 to 9),
# COMPARE_TIGERVNC_ARGS adds to TigerVNC's viewer's (-AutoSelect=0 keeps it to the quality
# it starts with: left alone it goes from 8 to 6 on a link under 16 Mbit/s); COMPARE_WORK
# names the runs to do, of "video text quiet slow" (with --still, of "still still-slow
# still-x11vnc still-x11vnc-slow").
#
# Build first: scripts/cargo.sh build --release -p rustytsc-session -p rfb --bins --examples
# Needs Xtigervnc, ffmpeg with libx264, ffplay, sway, gcc, wayland-scanner and python3
# (and x11vnc for its two runs, which are left out without it).
# The films are made once (~/.cache/rustytsc/compare). The figures and each run's logs
# go to local/compare/DATE-vnc (not committed), the table to its summary.md; about
# fourteen minutes for all. The figures are this machine's: they compare the viewers with
# one another, here.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
VW=${RT_VIEWERS_DIR:-$HOME/.cache/rustytsc/viewers}
CLIPS=$HOME/.cache/rustytsc/compare
ARGS=("$@")
FETCH= STILL= JOBS=1 SECONDS_EACH=20 SLOW_KBIT=10000 VIEWERS=
while [ $# -gt 0 ]; do
    case "$1" in
        --fetch) FETCH=1 ;;
        --still) STILL=1 ;;
        --jobs) JOBS=${2:?--jobs N}; shift ;;
        --seconds) SECONDS_EACH=${2:?--seconds N}; shift ;;
        --slow) SLOW_KBIT=${2:?--slow KBIT}; shift ;;
        --viewers) VIEWERS=${2:?--viewers \"NAME...\"}; shift ;;
        *) echo "usage: scripts/compare-vnc.sh [--fetch] [--still [--jobs N]] [--seconds N] [--slow KBIT] [--viewers \"NAME...\"]"; exit 2 ;;
    esac
    shift
done
if [ -n "$STILL" ]; then
    : "${VIEWERS:=rustytsc rustytsc-jpeg rustytsc-jpeg-asis tigervnc remote-viewer remmina}"
    WORK=${COMPARE_WORK:-still still-slow still-x11vnc still-x11vnc-slow}
else
    : "${VIEWERS:=screen rustytsc rustytsc-jpeg tigervnc remote-viewer remmina}"
    WORK=${COMPARE_WORK:-video text quiet slow}
fi
case "$SECONDS_EACH$SLOW_KBIT$JOBS" in *[!0-9]*) echo "--seconds, --slow and --jobs take whole numbers"; exit 2 ;; esac
[ "$JOBS" -ge 1 ] && [ "$JOBS" -le 8 ] || { echo "--jobs: 1 to 8"; exit 2; }
[ "$SECONDS_EACH" -ge 8 ] && [ "$SECONDS_EACH" -le 40 ] || { echo "--seconds: 8 to 40 (the films are 51 seconds long)"; exit 2; }

# --- The other viewers, unpacked ----------------------------------------------------------
PACKAGES="tigervnc-viewer libfltk1.3t64 libfltk-images1.3t64 xwayland libxcvt0 xserver-common
    remmina remmina-common remmina-plugin-vnc libavahi-ui-gtk3-0 libayatana-ido3-0.4-0 libayatana-indicator3-7
    libdbusmenu-glib4 libdbusmenu-gtk3-4 libayatana-appindicator3-1 libvte-2.91-common libvte-2.91-0
    virt-viewer libcacard0 liborc-0.4-0t64 libgstreamer-plugins-base1.0-0 libgvnc-1.0-0 libgtk-vnc-2.0-0
    libphodav-3.0-common libphodav-3.0-0 libusbredirparser1t64 libusbredirhost1t64 libspice-client-glib-2.0-8
    libspice-client-gtk-3.0-5 libyajl2 libvirt0 libvirt-glib-1.0-0"
if [ -n "$FETCH" ] && [ -z "${RT_HEADLESS_DIR:-}" ]; then
    mkdir -p "$VW/debs" "$VW/root" || exit 2
    # shellcheck disable=SC2086
    ( cd "$VW/debs" && apt-get download $PACKAGES ) || { echo "the packages didn't all come (apt-get download)"; exit 2; }
    for d in "$VW"/debs/*.deb; do dpkg -x "$d" "$VW/root" || exit 2; done
    # Remmina's copy, told where its plugins are: the path is in the program, and has
    # to fit in the place of the one it has.
    mkdir -p "$VW/rp" && cp "$VW/root/usr/lib/x86_64-linux-gnu/remmina/plugins/remmina-plugin-vnc.so" "$VW/rp/" &&
        python3 - "$VW/root/usr/bin/remmina" "$VW/remmina" "$VW/rp" <<'PY' && chmod +x "$VW/remmina" || echo "Remmina's copy couldn't be made: it is left out"
import sys
src, dst, new = sys.argv[1], sys.argv[2], sys.argv[3].encode()
old = b"/usr/lib/x86_64-linux-gnu/remmina/plugins\0"
data = open(src, "rb").read()
if data.count(old) != 1 or len(new) >= len(old):
    sys.exit("the plugin folder's path isn't in the program once, or the new one (%d characters) is too long" % len(new))
open(dst, "wb").write(data.replace(old, new + b"\0" * (len(old) - len(new))))
PY
fi

# --- The films: 1536 frames (51.2 s at 30 a second), the frame's number in eight cells ----
# The number as a Gray code (cell k is bit k of n xor bit k+1, of n's low eight bits): one
# cell changes from a frame to the next, so a picture drawn in pieces never reads as a
# number that wasn't sent.
films() {
MARK="drawbox=x=0:y=0:w=48:h=24:color=magenta:t=fill,drawbox=x=48:y=0:w=192:h=24:color=black:t=fill"
for k in 0 1 2 3 4 5 6; do
    MARK="$MARK,drawbox=x=$(( 48 + 24 * k )):y=0:w=24:h=24:color=white:t=fill:enable='eq(mod(floor(n/$(( 1 << k ))),2)+mod(floor(n/$(( 2 << k ))),2),1)'"
done
MARK="$MARK,drawbox=x=$(( 48 + 24 * 7 )):y=0:w=24:h=24:color=white:t=fill:enable='eq(mod(floor(n/128),2),1)'"
if [ ! -s "$CLIPS/video-3.mkv" ]; then
    echo "making the film (once)..."
    ffmpeg -loglevel error -y -f lavfi -i "mandelbrot=size=1280x720:rate=30" -frames:v 1536 -vf "$MARK,format=yuv420p" \
        -c:v libx264 -preset veryfast -crf 14 -g 30 "$CLIPS/video-3.tmp.mkv" && mv "$CLIPS/video-3.tmp.mkv" "$CLIPS/video-3.mkv" || { echo "the film couldn't be made"; exit 2; }
fi
if [ ! -s "$CLIPS/text-3.mkv" ]; then
    echo "making the scrolling text (once)..."
    python3 - > "$CLIPS/text.txt" <<'PY'
import random
r = random.Random(7)
words = "the session window picture server desktop screen pointer keyboard update frame colour pixel sound clipboard file line monitor size reconnect password keyring layout shortcut encoding quality bandwidth latency a of to and in is it for on with as by at from".split()
for n in range(340):
    line = "%4d  " % (n + 1)
    while len(line) < 96:
        line += r.choice(words) + " "
    print(line.rstrip())
PY
    FONT=/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf
    [ -r "$FONT" ] && FONT="fontfile=$FONT" || FONT="font=monospace"
    ffmpeg -loglevel error -y -f lavfi -i "color=c=white:size=1280x720:rate=30" -frames:v 1536 \
        -vf "drawtext=$FONT:textfile=$CLIPS/text.txt:fontsize=15:fontcolor=black:x=24:y=60-90*t:line_spacing=3,$MARK,format=yuv444p" \
        -c:v libx264 -preset veryfast -qp 0 -g 30 "$CLIPS/text-3.tmp.mkv" && mv "$CLIPS/text-3.tmp.mkv" "$CLIPS/text-3.mkv" || { echo "the scrolling text couldn't be made"; exit 2; }
fi
if [ -n "$STILL" ] && [ ! -s "$CLIPS/still-2.mkv" ]; then
    echo "making the film that stops (once)..."
    python3 - > "$CLIPS/still.txt" <<'PY'
import random
r = random.Random(11)
words = "the session window picture server desktop screen pointer keyboard update frame colour pixel sound clipboard file line monitor size reconnect password keyring layout shortcut encoding quality bandwidth latency a of to and in is it for on with as by at from".split()
for n in range(8):
    line = "%d  " % (n + 1)
    while len(line) < 82:
        line += r.choice(words) + " "
    print(line.rstrip())
PY
    FONT=/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf
    [ -r "$FONT" ] && FONT="fontfile=$FONT" || FONT="font=sans"
    PANEL=
    for band in "60 white black" "220 white red" "380 0x0000c0 yellow"; do
        read -r top ground ink <<< "$band"
        PANEL="${PANEL}drawbox=x=640:y=$top:w=600:h=160:color=$ground:t=fill,drawtext=$FONT:textfile=$CLIPS/still.txt:fontsize=13:fontcolor=$ink:x=652:y=$(( top + 10 )):line_spacing=4,"
    done
    # 360 frames that move, then the last one for a second more: the player has it for
    # sure, and holds it. A second magenta block in the bottom right corner: a viewer
    # that shows it shows the whole desktop.
    ffmpeg -loglevel error -y -f lavfi -t 12 -i "mandelbrot=size=1280x720:rate=30" \
        -vf "$PANEL$MARK,drawbox=x=1232:y=696:w=48:h=24:color=magenta:t=fill,tpad=stop_mode=clone:stop_duration=1,format=yuv444p" \
        -c:v libx264 -preset veryfast -crf 10 -g 30 "$CLIPS/still-2.tmp.mkv" && mv "$CLIPS/still-2.tmp.mkv" "$CLIPS/still-2.mkv" || { echo "the film that stops couldn't be made"; exit 2; }
fi
}

# --- --jobs: a viewer or two to each job, with a server, a desktop and ports of its own ----
if [ "$JOBS" -gt 1 ] && [ -z "${COMPARE_SLOT:-}" ]; then
    [ -n "$STILL" ] || { echo "--jobs goes with --still alone: the other runs measure time, and would measure one another"; exit 2; }
    OUT=${COMPARE_OUT:-$ROOT/local/compare/$(date +%Y-%m-%d_%H%M%S)-vnc}
    mkdir -p "$OUT" "$CLIPS" || exit 2
    films
    JOB_PIDS=() JOB_NAMES=()
    for (( j = 1; j <= JOBS; j++ )); do
        group= k=0
        for viewer in $VIEWERS; do
            [ $(( k % JOBS + 1 )) -eq "$j" ] && group="$group $viewer"
            k=$(( k + 1 ))
        done
        [ -n "$group" ] || continue
        COMPARE_SLOT=$j COMPARE_OUT=$OUT/job$j SMOKE_DIR=/tmp/rt-compare-vnc-$j bash "$0" --still --slow "$SLOW_KBIT" --viewers "$group" > "$OUT/job$j.log" 2>&1 &
        JOB_PIDS+=($!) JOB_NAMES+=("$j")
        echo "job $j:$group (its log: $OUT/job$j.log)"
    done
    trap 'echo "interrupted: stopping the jobs"; kill "${JOB_PIDS[@]}" 2> /dev/null; wait; exit 130' INT TERM HUP
    # A job that ended early has no rows for its viewers: said, and in the status.
    WORST=0
    for (( k = 0; k < ${#JOB_PIDS[@]}; k++ )); do
        wait "${JOB_PIDS[k]}"
        rc=$?
        [ "$rc" = 0 ] && continue
        [ "$rc" -gt "$WORST" ] && WORST=$rc
        echo "FAILED: job ${JOB_NAMES[k]} (exit $rc): its viewers may be missing below: $(tail -1 "$OUT/job${JOB_NAMES[k]}.log") (the rest: $OUT/job${JOB_NAMES[k]}.log)"
    done
    grep -h ": left out$\|^no viewer named " "$OUT"/job*.log
    : > "$OUT/results.txt"
    for viewer in $VIEWERS; do cat "$OUT"/job*/results.txt 2> /dev/null | grep "^viewer=$viewer " >> "$OUT/results.txt"; done
    cat "$OUT"/job*/conditions.txt 2> /dev/null | awk -F= '!seen[$1]++' > "$OUT/conditions.txt"
    python3 "$ROOT/tests/compare/summary.py" table "$OUT/results.txt" "$OUT/conditions.txt" | tee "$OUT/summary.md"
    echo
    echo "the figures: $OUT; each job's logs and pictures: its job folder there"
    exit "$WORST"
fi

if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "${ARGS[@]}"
fi

REL=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/release
OUT=${COMPARE_OUT:-$ROOT/local/compare/$(date +%Y-%m-%d_%H%M%S)-vnc}
W=${SMOKE_DIR:-/tmp/rt-compare-vnc}
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
PORT=5990 XDISPLAY=90 SLOW_PORT=5991 LOCAL=92 X11VNC_PORT=5992 X11VNC_SLOW_PORT=5993
# A job of --jobs: ports and displays of its own.
if [ "${COMPARE_SLOT:-0}" -gt 0 ]; then
    PORT=$(( 25990 + 10 * COMPARE_SLOT )) XDISPLAY=$(( 90 + 10 * COMPARE_SLOT ))
    SLOW_PORT=$(( PORT + 1 )) LOCAL=$(( XDISPLAY + 2 )) X11VNC_PORT=$(( PORT + 2 )) X11VNC_SLOW_PORT=$(( PORT + 3 ))
fi
# The film that stops: its last frame's number, and when the picture is then read (ms).
STILL_LAST=359 STILL_AT="250 1000 3000 6000"
for tool in Xtigervnc ffmpeg ffplay gcc wayland-scanner python3 swaymsg; do command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }; done
ffmpeg -hide_banner -encoders 2> /dev/null | grep -q libx264 || { echo "ffmpeg has no libx264 to make the films with"; exit 2; }
[ -x "$REL/rustytsc-session" ] && [ -x "$REL/examples/slow" ] || { echo "no release build: scripts/cargo.sh build --release -p rustytsc-session -p rfb --bins --examples"; exit 2; }

# A viewer's program: the machine's own first, else the unpacked one (with its
# libraries: set for the unpacked programs alone, never for ours).
UNPACKED_LIBS=$VW/root/usr/lib/x86_64-linux-gnu
program() {
    local name
    for name in "$@"; do
        if command -v "$name" > /dev/null; then command -v "$name"; return 0; fi
    done
    for name in "$@"; do
        [ -x "$VW/$name" ] && { echo "$VW/$name"; return 0; }
        [ -x "$VW/root/usr/bin/$name" ] && { echo "$VW/root/usr/bin/$name"; return 0; }
    done
    return 1
}
libs_for() { case "$1" in "$VW"/*) echo "$UNPACKED_LIBS${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" ;; *) echo "${LD_LIBRARY_PATH:-}" ;; esac; }
# unpacked PROGRAM ARGS... &: the program in this shell's place, so only ever started
# with "&" (its process is then the job's).
unpacked() { LD_LIBRARY_PATH=$(libs_for "$1") exec "$@"; }
XWAYLAND=$(program Xwayland) || XWAYLAND=
TIGERVNC=$(program xtigervncviewer vncviewer) || TIGERVNC=
REMOTE_VIEWER=$(program remote-viewer) || REMOTE_VIEWER=
REMMINA=$(program remmina) || REMMINA=
# A version, from the package that has the program (the machine's, or the unpacked one).
version() {
    local deb
    deb=$(dpkg-query -W -f '${Version}' "$1" 2> /dev/null)
    [ -n "$deb" ] && { echo "$deb"; return 0; }
    deb=$(ls "$VW"/debs/"$1"_*.deb 2> /dev/null | head -1)
    [ -n "$deb" ] && dpkg-deb -f "$deb" Version
}

PIDS=()
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    local p
    for p in "${PIDS[@]}"; do kill "$p" 2> /dev/null; done
    smoke_term "^$REL/rustytsc-session "
    smoke_kill KILL "^$REL/rustytsc-session "
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the viewers, the server and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
mkdir -p "$OUT" "$CLIPS" || exit 2

# --- The helpers --------------------------------------------------------------------------
smoke_build_helpers || exit 2
SC_XML=$(ls -d "$HOME"/.cargo/registry/src/*/wayland-protocols-wlr-*/wlr-protocols/unstable/wlr-screencopy-unstable-v1.xml 2> /dev/null | head -1)
[ -n "$SC_XML" ] || { echo "no wlr-screencopy-unstable-v1.xml in the cargo registry (build the workspace first)"; exit 2; }
(
    cd "$W" &&
        wayland-scanner client-header "$SC_XML" sc-client.h && wayland-scanner private-code "$SC_XML" sc-protocol.c &&
        gcc -O2 -Wall -Wno-unused-parameter -I. -o watch "$ROOT/tests/compare/watch.c" vk-protocol.c sc-protocol.c $(pkg-config --cflags --libs wayland-client) &&
        gcc -O2 -Wall -o answer "$ROOT/tests/compare/answer.c" $(pkg-config --cflags --libs x11) &&
        gcc -O2 -Wall -o differ "$ROOT/tests/compare/differ.c" &&
        gcc -O2 -Wall -o xfocus "$ROOT/tests/compare/xfocus.c" $(pkg-config --cflags --libs x11)
) || { echo "the helpers didn't build (tests/compare/watch.c, answer.c, differ.c, xfocus.c)"; exit 2; }

films

# --- The desktop here, the server, the slow link -----------------------------------------
smoke_start_sway <<'CFG' || { stop; exit 2; }
for_window [shell=".*"] floating enable, move position 0 0
CFG
smoke_watchdog 1500
SWAY_PID=$(pgrep -f "sway -d -c $W/sway.cfg" | head -1)
on_x() { env -u WAYLAND_DISPLAY DISPLAY=":$XDISPLAY" "$@"; }
env -u WAYLAND_DISPLAY Xtigervnc ":$XDISPLAY" -rfbport "$PORT" -localhost=1 -geometry 1280x720 -depth 24 -SecurityTypes None \
    -AcceptSetDesktopSize=0 -desktop compare -noreset > "$W/xvnc.log" 2>&1 &
PIDS+=($!)
for _ in $(seq 50); do on_x xsetroot -solid '#205080' 2> /dev/null && break; sleep 0.1; done
on_x xsetroot -solid '#205080' || { echo "Xvnc didn't start:"; tail -3 "$W/xvnc.log"; stop; exit 2; }
"$REL/examples/slow" "$SLOW_PORT" "127.0.0.1:$PORT" "$SLOW_KBIT" > "$W/slow.log" 2>&1 &
PIDS+=($!)
# x11vnc on the same display, for its runs alone (it reads the screen over and over).
X11VNC=
case " $WORK " in *x11vnc*)
    if command -v x11vnc > /dev/null; then
        # (x11vnc gives up where it sees a Wayland session around it.)
        env -u WAYLAND_DISPLAY -u XDG_SESSION_TYPE x11vnc -display ":$XDISPLAY" -rfbport "$X11VNC_PORT" -localhost -nopw -forever -shared > "$W/x11vnc.log" 2>&1 &
        PIDS+=($!) X11VNC=1
        "$REL/examples/slow" "$X11VNC_SLOW_PORT" "127.0.0.1:$X11VNC_PORT" "$SLOW_KBIT" > "$W/slow-x11vnc.log" 2>&1 &
        PIDS+=($!)
        for _ in $(seq 50); do grep -q "PORT=$X11VNC_PORT" "$W/x11vnc.log" && break; sleep 0.1; done
    else
        echo "x11vnc is missing: its runs are left out"
    fi ;;
esac

# cpu PID...: the processor time so far of those processes and all that descend from
# them, in ms (with what their ended children took).
cat > "$W/cpu.py" <<'PY'
import os, sys
tick = os.sysconf("SC_CLK_TCK")
stat = {}
for p in os.listdir("/proc"):
    if p.isdigit():
        try:
            f = open("/proc/%s/stat" % p).read().rsplit(")", 1)[1].split()
            stat[int(p)] = (int(f[1]), sum(int(x) for x in f[11:15]))
        except (OSError, IndexError, ValueError):
            pass
want = {int(a) for a in sys.argv[1:]}
grew = True
while grew:
    more = {p for p, (parent, _) in stat.items() if parent in want} - want
    grew = bool(more)
    want |= more
print(sum(stat[p][1] for p in want if p in stat) * 1000 // tick)
PY
cpu() { python3 "$W/cpu.py" "$@"; }
now_ms() { date +%s%3N; }

# start_viewer NAME PORT: the viewer, connected to that port. Sets VPIDS (the processes
# whose time is the viewer's) and leaves what it started in VKILL.
start_viewer() {
    local name=$1 port=$2
    VPIDS=() VKILL=()
    case "$name" in
        rustytsc | rustytsc-jpeg | rustytsc-jpeg-asis)
            printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\nvnc allow none:i:1\n' "$port" > "$W/compare.rustytsc"
            [ -n "${COMPARE_ENCODING:-}" ] && echo "vnc encoding:s:$COMPARE_ENCODING" >> "$W/compare.rustytsc"
            [ -n "${COMPARE_COMPRESSION:-}" ] && echo "vnc compression:i:$COMPARE_COMPRESSION" >> "$W/compare.rustytsc"
            [ "$name" != rustytsc ] && echo "vnc quality:i:${COMPARE_QUALITY:-8}" >> "$W/compare.rustytsc"
            [ "$name" = rustytsc-jpeg-asis ] && echo "vnc repair:i:0" >> "$W/compare.rustytsc"
            # With --still, its trace: what it asked for again, and how much that was.
            # shellcheck disable=SC2086
            setsid "$REL/rustytsc-session" "$W/compare.rustytsc" /w:1280 /h:720 --trust-file ${STILL:+--debug=vnc} ${COMPARE_SESSION_ARGS:-} < /dev/null > "$RUN.viewer.log" 2>&1 &
            VPIDS=($!) VKILL=($!) ;;
        tigervnc)
            # shellcheck disable=SC2086
            # An X program: on an Xwayland of its own (a window of the sway here), since
            # sway's own needs /tmp/.X11-unix to be root's, which it isn't everywhere.
            # Its screen is larger than the desktop: on one of the desktop's own size
            # the viewer makes its window smaller, and shows a part with scroll bars.
            unpacked "$XWAYLAND" ":$LOCAL" -geometry "${SWAY_W}x$SWAY_H" -noreset > "$RUN.xwayland.log" 2>&1 &
            VPIDS=($!) VKILL=($!)
            for _ in $(seq 50); do [ -S "/tmp/.X11-unix/X$LOCAL" ] && break; sleep 0.1; done
            env -u WAYLAND_DISPLAY DISPLAY=":$LOCAL" LD_LIBRARY_PATH="$(libs_for "$TIGERVNC")" "$TIGERVNC" ${COMPARE_TIGERVNC_ARGS:-} "127.0.0.1::$port" > "$RUN.viewer.log" 2>&1 &
            VPIDS+=($!) VKILL+=($!) ;;
        remote-viewer)
            unpacked "$REMOTE_VIEWER" "vnc://127.0.0.1:$port" > "$RUN.viewer.log" 2>&1 &
            VPIDS=($!) VKILL=($!) ;;
        remmina)
            unpacked "$REMMINA" -c "vnc://127.0.0.1:$port" > "$RUN.viewer.log" 2>&1 &
            VPIDS=($!) VKILL=($!) ;;
    esac
}
stop_viewer() {
    local p i
    for (( i = ${#VKILL[@]} - 1; i >= 0; i-- )); do kill "${VKILL[$i]}" 2> /dev/null; done
    for p in "${VKILL[@]}"; do
        for _ in $(seq 30); do kill -0 "$p" 2> /dev/null || break; sleep 0.1; done
        kill -9 "$p" 2> /dev/null
        wait "$p" 2> /dev/null
    done
    VKILL=() VPIDS=()
}

# run VIEWER WORKLOAD: one connection, measured; a line of key=value in $OUT/results.txt.
run() {
    local viewer=$1 work=$2 port=$PORT film= keys=0 seconds=$SECONDS_EACH still=
    # (Looked for in either case: TigerVNC 1.15 says "Accepted", older ones "accepted".)
    local server_log=$W/xvnc.log accepted="Connections: accepted" closed="Connections: closed"
    RUN=$OUT/$viewer-$work
    case "$work" in
        video) film=$CLIPS/video-3.mkv keys=8 ;;
        text) film=$CLIPS/text-3.mkv ;;
        quiet) keys=20 ;;
        slow) film=$CLIPS/video-3.mkv keys=8 port=$SLOW_PORT ;;
        still) still=1 ;;
        still-slow) still=1 port=$SLOW_PORT ;;
        still-x11vnc | still-x11vnc-slow)
            [ -n "$X11VNC" ] || return 0
            still=1 port=$X11VNC_PORT server_log=$W/x11vnc.log accepted="Got connection from client" closed="Client .* gone"
            [ "$work" = still-x11vnc-slow ] && port=$X11VNC_SLOW_PORT ;;
        *) echo "no run named $work"; return 0 ;;
    esac
    echo "--- $viewer, $work"
    local display=":$XDISPLAY" local_x= film_pid= answer_pid=
    if [ "$viewer" = screen ]; then
        # No viewer: the film and the answer on an X server that is a window here.
        case "$work" in slow | still*) return 0 ;; esac
        unpacked "$XWAYLAND" ":$LOCAL" -geometry 1280x720 -noreset > "$RUN.xwayland.log" 2>&1 &
        local_x=$!
        for _ in $(seq 50); do [ -S "/tmp/.X11-unix/X$LOCAL" ] && break; sleep 0.1; done
        display=":$LOCAL"
    fi
    if [ -n "$film" ]; then
        env -u WAYLAND_DISPLAY DISPLAY="$display" SDL_VIDEODRIVER=x11 ffplay -loglevel error -noborder -left 0 -top 0 -an "$film" > "$RUN.ffplay.log" 2>&1 &
        film_pid=$!
        sleep 1
    fi
    env -u WAYLAND_DISPLAY DISPLAY="$display" "$W/answer" > /dev/null 2>&1 &
    answer_pid=$!
    local mark connected=0
    mark=$(wc -l < "$server_log")
    VPIDS=() VKILL=()
    if [ "$viewer" != screen ]; then
        start_viewer "$viewer" "$port"
        for _ in $(seq 100); do tail -n +"$(( mark + 1 ))" "$server_log" | grep -qi "$accepted" && break; sleep 0.1; done
        connected=$(now_ms)
    else
        VPIDS=("$local_x")
    fi
    local where="" ox oy scale ax ay result=""
    where=$("$W/watch" locate 2> "$RUN.watch.err") || where=$("$W/watch" locate 2>> "$RUN.watch.err")
    if [ -n "$where" ]; then
        read -r _ ox oy _ scale _ ax ay <<< "$where"
        # The pointer on the answer, with a click: a viewer that types only where it
        # was clicked into is.
        timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" "$ax" "$ay" > /dev/null 2>&1
        # On its bare X server, TigerVNC's viewer is given the focus: no window manager does.
        [ "$viewer" = tigervnc ] && env -u WAYLAND_DISPLAY DISPLAY=":$LOCAL" "$W/xfocus"
        sleep 2
        # Which window has the keyboard, for the run's log: a viewer without it gets no key.
        swaymsg -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("pid"):
        print("window %s pid %s focused %s rect %s" % (n.get("app_id") or n.get("name"), n.get("pid"), n.get("focused"), n.get("rect")))
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))' > "$RUN.windows.txt" 2>&1
        if [ -n "$still" ]; then
            # The film only now, so that all of it is seen; then its last frame, and the
            # picture at each time after it beside the server's own.
            env -u WAYLAND_DISPLAY DISPLAY="$display" SDL_VIDEODRIVER=x11 ffplay -loglevel error -noborder -left 0 -top 0 -an "$CLIPS/still-2.mkv" > "$RUN.ffplay.log" 2>&1 &
            film_pid=$!
            # shellcheck disable=SC2086
            "$W/watch" still "$STILL_LAST" "$RUN" $STILL_AT > "$RUN.watch.txt" 2>> "$RUN.watch.err"
            result="viewer=$viewer work=$work scale=$scale $(grep '^still ' "$RUN.watch.txt" | cut -d' ' -f2-)"
            if grep -q '^still .*saved=' "$RUN.watch.txt" &&
                on_x ffmpeg -loglevel error -y -f x11grab -draw_mouse 0 -video_size 1280x720 -i ":$XDISPLAY" -frames:v 1 "$RUN.server.ppm" < /dev/null 2>> "$RUN.watch.err"; then
                local ms
                for ms in $STILL_AT; do result="$result $("$W/differ" "at$ms" "$RUN.server.ppm" "$RUN-$ms.ppm" 1148 608 64 64 2>> "$RUN.watch.err")"; done
                for ms in ${STILL_AT%% *} ${STILL_AT##* }; do python3 "$ROOT/scripts/ppm2png.py" "$RUN-$ms.ppm" "$RUN-$ms.png" > /dev/null 2>&1; done
                python3 "$ROOT/scripts/ppm2png.py" "$RUN.server.ppm" "$RUN.server.png" > /dev/null 2>&1
            fi
            rm -f "$RUN".server.ppm "$RUN"-*.ppm
            case "$viewer" in rustytsc*) result="$result $(python3 "$ROOT/tests/compare/summary.py" repair "$RUN.viewer.log")" ;; esac
        else
        local c0 s0 t0 c1 s1 t1
        c0=$(cpu "${VPIDS[@]}") s0=$(cpu "$SWAY_PID") t0=$(now_ms)
        "$W/watch" run "$seconds" "$keys" > "$RUN.watch.txt" 2>> "$RUN.watch.err"
        c1=$(cpu "${VPIDS[@]}") s1=$(cpu "$SWAY_PID") t1=$(now_ms)
        result="viewer=$viewer work=$work scale=$scale cpu_ms=$(( c1 - c0 )) compositor_ms=$(( s1 - s0 )) wall_ms=$(( t1 - t0 ))"
        result="$result $(grep '^frames ' "$RUN.watch.txt" | cut -d' ' -f2-) $(grep '^keys ' "$RUN.watch.txt" | cut -d' ' -f2- | sed 's/median_ms/key_median_ms/; s/p90_ms/key_p90_ms/; s/worst_ms/key_worst_ms/')"
        grim -t ppm "$RUN.ppm" 2> /dev/null && python3 "$ROOT/scripts/ppm2png.py" "$RUN.ppm" "$RUN.png" > /dev/null 2>&1; rm -f "$RUN.ppm"
        fi
    else
        result="viewer=$viewer work=$work failed=no-picture"
        echo "    no picture of the desktop on the screen: $(tail -1 "$RUN.watch.err")"
        grim -t ppm "$RUN.ppm" 2> /dev/null && python3 "$ROOT/scripts/ppm2png.py" "$RUN.ppm" "$RUN.png" > /dev/null 2>&1; rm -f "$RUN.ppm"
    fi
    local ended
    ended=$(now_ms)
    stop_viewer
    if [ "$viewer" != screen ]; then
        # What the server sent on this connection, by its own count.
        for _ in $(seq 30); do tail -n +"$(( mark + 1 ))" "$server_log" | grep -qi "$closed" && break; sleep 0.1; done
        sleep 0.2
        tail -n +"$(( mark + 1 ))" "$server_log" > "$RUN.server.log"
        result="$result connected_ms=$(( ended - connected )) $(python3 "$ROOT/tests/compare/summary.py" server "$RUN.server.log")"
    fi
    kill "$answer_pid" $film_pid 2> /dev/null
    [ -n "$local_x" ] && { kill "$local_x" 2> /dev/null; wait "$local_x" 2> /dev/null; }
    wait "$answer_pid" $film_pid 2> /dev/null
    echo "$result" >> "$OUT/results.txt"
    echo "    $result"
    sleep 1
}

: > "$OUT/results.txt"
{
    echo "date=$(date +%Y-%m-%d) seconds=$SECONDS_EACH slow_kbit=$SLOW_KBIT"
    echo "machine=$(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2- | sed 's/^ //'), $(nproc) threads; $(uname -sr)"
    echo "rustytsc=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
    echo "server=Xtigervnc $(version tigervnc-standalone-server)${X11VNC:+, x11vnc $(version x11vnc)}"
    echo "others=TigerVNC's vncviewer $(version tigervnc-viewer), remote-viewer $(version virt-viewer) with gtk-vnc $(version libgtk-vnc-2.0-0), Remmina $(version remmina) with libvncclient $(version libvncclient1), Xwayland $(version xwayland), sway $(version sway)"
} > "$OUT/conditions.txt"

for viewer in $VIEWERS; do
    case "$viewer" in
        screen) [ -n "$XWAYLAND" ] || { echo "screen: no Xwayland (--fetch gets one): left out"; continue; } ;;
        rustytsc | rustytsc-jpeg | rustytsc-jpeg-asis) ;;
        tigervnc) [ -n "$TIGERVNC" ] && [ -n "$XWAYLAND" ] || { echo "tigervnc: no vncviewer or no Xwayland (--fetch gets them): left out"; continue; } ;;
        remote-viewer) [ -n "$REMOTE_VIEWER" ] || { echo "remote-viewer: not here (--fetch gets it): left out"; continue; } ;;
        remmina) [ -n "$REMMINA" ] || { echo "remmina: not here (--fetch gets it): left out"; continue; } ;;
        *) echo "no viewer named $viewer (screen, rustytsc, rustytsc-jpeg, rustytsc-jpeg-asis, tigervnc, remote-viewer, remmina)"; continue ;;
    esac
    for work in $WORK; do run "$viewer" "$work"; done
done

python3 "$ROOT/tests/compare/summary.py" table "$OUT/results.txt" "$OUT/conditions.txt" | tee "$OUT/summary.md"
echo
echo "the figures, each run's logs and a picture of each: $OUT"
