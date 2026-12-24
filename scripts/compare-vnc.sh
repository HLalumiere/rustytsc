#!/usr/bin/env bash
# rustytsc's VNC sessions measured beside other viewers: the same server, the same
# desktop, the same film, the same keys, one viewer after the other, with nobody at the
# keyboard. What the README and the wiki say VNC does better comes from here
# (docs/PROTOCOLS-PLAN.md, "Better is measured, not claimed").
#
#   scripts/compare-vnc.sh [--fetch] [--seconds N] [--slow KBIT] [--viewers "NAME..."]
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
# COMPARE_TIGERVNC_ARGS adds to TigerVNC's viewer's (-AutoSelect=0 keeps it to the quality
# it starts with: left alone it goes from 8 to 6 on a link under 16 Mbit/s); COMPARE_WORK
# names the runs to do, of "video text quiet slow".
#
# Build first: scripts/cargo.sh build --release -p rustytsc-session -p rfb --bins --examples
# Needs Xtigervnc, ffmpeg with libx264, ffplay, sway, gcc, wayland-scanner and python3.
# The films are made once (~/.cache/rustytsc/compare). The figures and each run's logs
# go to local/compare/DATE-vnc (not committed), the table to its summary.md; about
# fourteen minutes for all. The figures are this machine's: they compare the viewers with
# one another, here.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
VW=${RT_VIEWERS_DIR:-$HOME/.cache/rustytsc/viewers}
CLIPS=$HOME/.cache/rustytsc/compare
ARGS=("$@")
FETCH= SECONDS_EACH=20 SLOW_KBIT=10000 VIEWERS="screen rustytsc rustytsc-jpeg tigervnc remote-viewer remmina"
while [ $# -gt 0 ]; do
    case "$1" in
        --fetch) FETCH=1 ;;
        --seconds) SECONDS_EACH=${2:?--seconds N}; shift ;;
        --slow) SLOW_KBIT=${2:?--slow KBIT}; shift ;;
        --viewers) VIEWERS=${2:?--viewers \"NAME...\"}; shift ;;
        *) echo "usage: scripts/compare-vnc.sh [--fetch] [--seconds N] [--slow KBIT] [--viewers \"NAME...\"]"; exit 2 ;;
    esac
    shift
done
case "$SECONDS_EACH$SLOW_KBIT" in *[!0-9]*) echo "--seconds and --slow take whole numbers"; exit 2 ;; esac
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

if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "${ARGS[@]}"
fi

REL=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/release
OUT=${COMPARE_OUT:-$ROOT/local/compare/$(date +%Y-%m-%d_%H%M%S)-vnc}
W=${SMOKE_DIR:-/tmp/rt-compare-vnc}
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
PORT=5990 XDISPLAY=90 SLOW_PORT=5991 LOCAL=92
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
        gcc -O2 -Wall -o xfocus "$ROOT/tests/compare/xfocus.c" $(pkg-config --cflags --libs x11)
) || { echo "the helpers didn't build (tests/compare/watch.c, answer.c, xfocus.c)"; exit 2; }

# --- The films: 1536 frames (51.2 s at 30 a second), the frame's number in eight cells ----
# The number as a Gray code (cell k is bit k of n xor bit k+1, of n's low eight bits): one
# cell changes from a frame to the next, so a picture drawn in pieces never reads as a
# number that wasn't sent.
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
        rustytsc | rustytsc-jpeg)
            printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\nvnc allow none:i:1\n' "$port" > "$W/compare.rustytsc"
            [ "$name" = rustytsc-jpeg ] && echo "vnc quality:i:${COMPARE_QUALITY:-8}" >> "$W/compare.rustytsc"
            # shellcheck disable=SC2086
            setsid "$REL/rustytsc-session" "$W/compare.rustytsc" /w:1280 /h:720 --trust-file ${COMPARE_SESSION_ARGS:-} < /dev/null > "$RUN.viewer.log" 2>&1 &
            VPIDS=($!) VKILL=($!) ;;
        tigervnc)
            # shellcheck disable=SC2086
            # An X program: on an Xwayland of its own (a window of the sway here), since
            # sway's own needs /tmp/.X11-unix to be root's, which it isn't everywhere.
            unpacked "$XWAYLAND" ":$LOCAL" -geometry 1280x720 -noreset > "$RUN.xwayland.log" 2>&1 &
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
    local viewer=$1 work=$2 port=$PORT film= keys=0 seconds=$SECONDS_EACH
    RUN=$OUT/$viewer-$work
    case "$work" in
        video) film=$CLIPS/video-3.mkv keys=8 ;;
        text) film=$CLIPS/text-3.mkv ;;
        quiet) keys=20 ;;
        slow) film=$CLIPS/video-3.mkv keys=8 port=$SLOW_PORT ;;
    esac
    echo "--- $viewer, $work"
    local display=":$XDISPLAY" local_x= film_pid= answer_pid=
    if [ "$viewer" = screen ]; then
        # No viewer: the film and the answer on an X server that is a window here.
        [ "$work" = slow ] && return 0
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
    mark=$(wc -l < "$W/xvnc.log")
    VPIDS=() VKILL=()
    if [ "$viewer" != screen ]; then
        start_viewer "$viewer" "$port"
        for _ in $(seq 100); do tail -n +"$(( mark + 1 ))" "$W/xvnc.log" | grep -q "Connections: accepted" && break; sleep 0.1; done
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
        local c0 s0 t0 c1 s1 t1
        c0=$(cpu "${VPIDS[@]}") s0=$(cpu "$SWAY_PID") t0=$(now_ms)
        "$W/watch" run "$seconds" "$keys" > "$RUN.watch.txt" 2>> "$RUN.watch.err"
        c1=$(cpu "${VPIDS[@]}") s1=$(cpu "$SWAY_PID") t1=$(now_ms)
        result="viewer=$viewer work=$work scale=$scale cpu_ms=$(( c1 - c0 )) compositor_ms=$(( s1 - s0 )) wall_ms=$(( t1 - t0 ))"
        result="$result $(grep '^frames ' "$RUN.watch.txt" | cut -d' ' -f2-) $(grep '^keys ' "$RUN.watch.txt" | cut -d' ' -f2- | sed 's/median_ms/key_median_ms/; s/p90_ms/key_p90_ms/; s/worst_ms/key_worst_ms/')"
        grim -t ppm "$RUN.ppm" 2> /dev/null && python3 "$ROOT/scripts/ppm2png.py" "$RUN.ppm" "$RUN.png" > /dev/null 2>&1; rm -f "$RUN.ppm"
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
        for _ in $(seq 30); do tail -n +"$(( mark + 1 ))" "$W/xvnc.log" | grep -q "Connections: closed" && break; sleep 0.1; done
        tail -n +"$(( mark + 1 ))" "$W/xvnc.log" > "$RUN.server.log"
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
    echo "server=Xtigervnc $(version tigervnc-standalone-server)"
    echo "others=TigerVNC's vncviewer $(version tigervnc-viewer), remote-viewer $(version virt-viewer) with gtk-vnc $(version libgtk-vnc-2.0-0), Remmina $(version remmina) with libvncclient $(version libvncclient1), Xwayland $(version xwayland), sway $(version sway)"
} > "$OUT/conditions.txt"

for viewer in $VIEWERS; do
    case "$viewer" in
        screen) [ -n "$XWAYLAND" ] || { echo "screen: no Xwayland (--fetch gets one): left out"; continue; } ;;
        rustytsc | rustytsc-jpeg) ;;
        tigervnc) [ -n "$TIGERVNC" ] && [ -n "$XWAYLAND" ] || { echo "tigervnc: no vncviewer or no Xwayland (--fetch gets them): left out"; continue; } ;;
        remote-viewer) [ -n "$REMOTE_VIEWER" ] || { echo "remote-viewer: not here (--fetch gets it): left out"; continue; } ;;
        remmina) [ -n "$REMMINA" ] || { echo "remmina: not here (--fetch gets it): left out"; continue; } ;;
        *) echo "no viewer named $viewer (screen, rustytsc, rustytsc-jpeg, tigervnc, remote-viewer, remmina)"; continue ;;
    esac
    for work in ${COMPARE_WORK:-video text quiet slow}; do run "$viewer" "$work"; done
done

python3 "$ROOT/tests/compare/summary.py" table "$OUT/results.txt" "$OUT/conditions.txt" | tee "$OUT/summary.md"
echo
echo "the figures, each run's logs and a picture of each: $OUT"
