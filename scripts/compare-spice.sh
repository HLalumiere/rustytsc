#!/usr/bin/env bash
# rustytsc's SPICE sessions measured beside other viewers, as scripts/compare-vnc.sh does
# VNC's: the same machine, the same film, the same keys, one viewer after the other, with
# nobody at the keyboard and nothing on your desktop (docs/PROTOCOLS-PLAN.md, "Better is
# measured, not claimed").
#
#   scripts/compare-spice.sh [--seconds N] [--slow KBIT] [--viewers "NAME..."] [--runs "NAME..."]
#                            [--links "KBIT/MS..."] [--repeat N]
#
# The machine is QEMU's, 1280x720, with one sector for a system (tests/compare/film.S): it
# plays a film from its memory and changes a block's colour at every key. The viewers, each
# with the settings it starts with:
#   rustytsc      the release build's rustytsc-session, drawing in shared memory as the
#                 others do: this desktop has no graphics card, and OpenGL done by the
#                 processor would be most of what is measured
#   remote-viewer virt-viewer's, which draws with spice-gtk
#   remmina       Remmina, where its SPICE plugin is installed
#
# The runs, a machine and a connection each:
#   video   a film over the whole desktop (30 frames a second, every pixel new in each), sent
#           as pictures: what QEMU does unless told otherwise
#   stream  the same, sent as video (streaming-video=all; MJPEG, the server's own choice). Not
#           run unless asked for, and nor is h264: with no sound playing, the client library
#           drops what comes late, and the server turns to video for some connections and
#           not for others, so one run says 30 frames a second and the next 5, with any
#           viewer. Look at what the server sent before comparing two
#   h264    the same as H.264, for rustytsc and Remmina, which can ask for it: the server sends
#           MJPEG to who doesn't, whatever its video-codec says, so remote-viewer is left out
#           (needs GStreamer's H.264, with plugins-bad)
#   text    a page of text scrolling by
#   window  a film in a window of 320x240 on a still page, and more keys: work beside a film
#   quiet   nothing moves: the processor time of a session that waits, then keys
#   slow    the film as video, each channel through a link of KBIT (10000: 10 Mbit/s), with
#           jpeg-wan-compression=never: libspice-server 0.16.0 turns to JPEG on a slow link
#           and sends pictures with stripes, whatever the viewer (docs/PROTOCOLS-PLAN.md)
# --links runs all of it over a slow connection instead, one after the other ("10000/30": 10
# Mbit/s each way, 30 ms there and back, a short queue), in a network of its own
# that needs no rights: every channel shares the link, as they do on a real one, and the
# server has the settings QEMU starts with. (The run "slow" isn't for it.) --repeat makes
# each run so many times, in turn, and lays out the medians and the range.
#
# What is measured, and how, is compare-vnc.sh's; what the server sent is the kernel's count
# for its connections.
#
# COMPARE_SETTINGS adds lines to rustytsc's connection file ("spice compression:s:lz4\n"),
# COMPARE_SESSION_ARGS arguments to rustytsc-session's, and COMPARE_KEYS says how many keys a
# "video" run presses, COMPARE_QUEUE how many packets a link holds (100), and COMPARE_NAME
# names the viewer in the figures (to tell settings apart). COMPARE_QEMU is another QEMU's command line, as one with an older
# SPICE server. About 14 seconds a run and viewer. The figures go to local/compare
# (COMPARE_OUT).
#
# Build first: scripts/cargo.sh build --release -p rustytsc-session -p rfb --bins --examples
# The films are compare-vnc.sh's: run that once before.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
ARGS=("$@")
SECONDS_EACH=8 SLOW_KBIT=10000 VIEWERS="rustytsc remote-viewer remmina" WORK="video text quiet slow" LINKS= REPEAT=1
while [ $# -gt 0 ]; do
    case "$1" in
        --seconds) SECONDS_EACH=$2; shift ;;
        --slow) SLOW_KBIT=$2; shift ;;
        --viewers) VIEWERS=$2; shift ;;
        --runs) WORK=$2; shift ;;
        --links) LINKS=$2; shift ;;
        --repeat) REPEAT=$2; shift ;;
        *) sed -n '2,/^set -u/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 2 ;;
    esac
    shift
done
case "$SECONDS_EACH$SLOW_KBIT$REPEAT" in *[!0-9]*) echo "--seconds, --slow and --repeat take whole numbers"; exit 2 ;; esac
for link in $LINKS; do [[ $link =~ ^[1-9][0-9]*/[0-9]+$ ]] || { echo "--links: \"KBIT/MS...\", such as \"10000/30 2000/60\""; exit 2; }; done
[[ -n $LINKS && " $WORK " == *" slow "* ]] && { echo "--links: name the --runs (video, text, quiet), without slow"; exit 2; }
[ "$SECONDS_EACH" -ge 8 ] && [ "$SECONDS_EACH" -le 60 ] || { echo "--seconds: 8 to 60"; exit 2; }
# (A machine or a viewer that crashes here leaves no core, and no notice on the desktop.)
prlimit --core=1:1 --pid $$
# (The network of its own is the whole run's: the desktop and the viewers are on this end.)
[ -n "${RT_HEADLESS_DIR:-}" ] || exec ${LINKS:+unshare --map-current-user --net --keep-caps} bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "${ARGS[@]}"

REL=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/release
CLIPS=$HOME/.cache/rustytsc/compare
OUT=${COMPARE_OUT:-$ROOT/local/compare/$(date +%Y-%m-%d_%H%M%S)-spice}
PORT=24890 SLOW_PORT=24891
# (Made afresh, so nothing of anyone's is ever cleared away for it.)
W=$(mktemp -d /tmp/rt-compare-spice.XXXXXX) || exit 2
source "$ROOT/tests/smoke/headless-sway.sh"
for tool in qemu-system-x86_64 ffmpeg gcc ld wayland-scanner python3 swaymsg grim ss; do command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }; done
[ -x "$REL/rustytsc-session" ] && [ -x "$REL/examples/slow" ] || { echo "no release build: scripts/cargo.sh build --release -p rustytsc-session -p rfb --bins --examples"; exit 2; }
[ -s "$CLIPS/video-3.mkv" ] && [ -s "$CLIPS/text-3.mkv" ] || { echo "no films: scripts/compare-vnc.sh makes them"; exit 2; }

PIDS=() QEMU= VIEWER= FAR=
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" $VIEWER $QEMU "${PIDS[@]}" 2> /dev/null
    smoke_stop_sway
    rm -rf "${W:?}"
}
trap 'echo "interrupted"; stop; exit 130' INT TERM HUP
trap stop EXIT
mkdir -p "$OUT" || exit 2

smoke_build_helpers || exit 2
SC_XML=$(ls -d "$HOME"/.cargo/registry/src/*/wayland-protocols-wlr-*/wlr-protocols/unstable/wlr-screencopy-unstable-v1.xml 2> /dev/null | head -1)
(
    cd "$W" &&
        wayland-scanner client-header "$SC_XML" sc-client.h && wayland-scanner private-code "$SC_XML" sc-protocol.c &&
        gcc -O2 -Wall -Wno-unused-parameter -I. -o watch "$ROOT/tests/compare/watch.c" vk-protocol.c sc-protocol.c $(pkg-config --cflags --libs wayland-client) &&
        gcc -c -m32 "$ROOT/tests/compare/film.S" -o film.o && ld -m elf_i386 -Ttext 0x7c00 --oformat binary film.o -o film.img
) || { echo "the helpers didn't build (tests/compare/watch.c, film.S)"; exit 2; }
# Frames enough for the number in their corner to go round once (0.9 GB each while it runs).
# (With a little noise in the film, so that every part of every frame is new: QEMU sends the
# parts that changed, and the server takes only a whole that changes for video.)
for film in video text window; do
    noise=; [ $film = video ] && noise="-vf noise=alls=6:allf=t,drawbox=0:0:48:24:magenta:fill"
    # (The window's: the text's first page, with the film's marks and a part of it.)
    if [ $film = window ]; then
        [[ " $WORK " == *" window "* ]] || continue
        ffmpeg -loglevel error -i "$CLIPS/video-3.mkv" -i "$CLIPS/text-3.mkv" -frames:v 256 -filter_complex \
            "[0]split[a][b];[a]crop=1280:24:0:0,drawbox=0:0:48:24:magenta:fill[marks];[b]scale=320:240,noise=alls=6:allf=t[film];[1]trim=end_frame=1,loop=-1:1,setpts=N/30/TB[page];[page][marks]overlay=0:0[p];[p][film]overlay=700:200:shortest=1" \
            -f rawvideo -pix_fmt bgr0 "$W/window.raw" < /dev/null || exit 2
        continue
    fi
    [[ " $WORK " == *" $film "* ]] || { [ $film = video ] && [[ " $WORK " =~ \ (stream|h264|slow|quiet)\  ]]; } || continue
    ffmpeg -loglevel error -i "$CLIPS/$film-3.mkv" -frames:v 256 $noise -f rawvideo -pix_fmt bgr0 "$W/$film.raw" < /dev/null || exit 2
done
smoke_start_sway <<'CFG' || { stop; exit 2; }
for_window [shell=".*"] floating enable, move position 0 0
for_window [app_id="(?i)remmina"] resize set 1560 960, move position 0 0
CFG
smoke_watchdog 1800
SWAY_PID=$(pgrep -f "sway -d -c $W/sway.cfg" | head -1)
# far COMMAND...: on the machine's end of the link, where there is one.
HOST=127.0.0.1
far() { "${THERE[@]}" "$@"; }
THERE=()
if [ -n "$LINKS" ]; then
    ip link set lo up
    unshare -n sleep infinity & FAR=$!; PIDS+=($FAR); THERE=(nsenter -t "$FAR" -n)
    until [ "$(readlink "/proc/$FAR/ns/net")" != "$(readlink /proc/$$/ns/net)" ]; do sleep 0.05; done
    # (No packets of many in one: the queue counts them.)
    ip link add near type veth peer name far netns "$FAR" && ip addr add 10.77.0.1/24 dev near && ip link set near up gso_max_segs 1 &&
        far ip link set lo up && far ip addr add 10.77.0.2/24 dev far && far ip link set far up gso_max_segs 1 || { echo "no network of our own"; stop; exit 2; }
    HOST=10.77.0.2
    # (GTK's icons come through a sandbox, bwrap, that can't be made in a network like this;
    # without them remote-viewer ends. Its loader, the system's own, is run as it is.)
    mkdir "$W/bin" && cat > "$W/bin/bwrap" <<'SH' && chmod +x "$W/bin/bwrap"
#!/bin/sh
while [ $# -gt 0 ]; do case "$1" in /usr/libexec/glycin-loaders/*) exec "$@" ;; esac; shift; done
exit 1
SH
    PATH=$W/bin:$PATH
fi
# link KBIT/MS: what the link is from now on.
link() {
    local shape="rate ${1%/*}kbit delay $(( ${1#*/} * 500 ))us limit ${COMPARE_QUEUE:-100}"
    tc qdisc replace dev near root netem $shape && far tc qdisc replace dev far root netem $shape
}
"$REL/examples/slow" "$SLOW_PORT" "127.0.0.1:$PORT" "$SLOW_KBIT" > "$W/slow.log" 2>&1 &
PIDS+=($!)

# cpu PID: the processor time so far of that process and what it started, in ms.
cpu() {
    python3 - "$1" <<'PY'
import os, sys
stat = {}
for p in filter(str.isdigit, os.listdir("/proc")):
    try:
        f = open("/proc/%s/stat" % p).read().rsplit(")", 1)[1].split()
        stat[int(p)] = (int(f[1]), sum(map(int, f[11:15])))
    except (OSError, IndexError):
        pass
want, grew = {int(sys.argv[1])}, True
while grew:
    more = {p for p, (parent, _) in stat.items() if parent in want} - want
    want |= more
    grew = bool(more)
print(sum(stat[p][1] for p in want if p in stat) * 1000 // os.sysconf("SC_CLK_TCK"))
PY
}
# sent: the bytes the server's connections have carried to the viewer.
sent() { far ss -Htin state established "sport = :$PORT" | grep -o 'bytes_sent:[0-9]*' | awk -F: '{ n += $2 } END { print n + 0 }'; }
now_ms() { date +%s%3N; }

# run VIEWER RUN LINK N: a line of key=value in $OUT/results.txt.
run() {
    local viewer=$1 work=$2 port=$PORT film=video frames=256 keys=6 streaming=off ask= asked= jpeg=auto where result
    local ox oy scale ax ay c0 s0 b0 t0 c1 s1 b1 t1
    RUN=$OUT/$viewer-$work${3:+-${3/\//-}}-$4
    case "$work" in
        video) [ -n "${COMPARE_KEYS:-}" ] && keys=$COMPARE_KEYS ;;
        text) film=text keys=0 ;;
        window) film=window keys=$(( SECONDS_EACH * 3 / 2 - 2 )) ;;
        quiet) frames=1 keys=15 ;;
        stream) streaming=all ;;
        h264)
            [ "$viewer" = remote-viewer ] && { echo "--- $viewer, $work: can't ask for H.264, left out"; return; }
            streaming=all ask="spice video codec:s:h264\n" asked="videocodec=3\n" ;;
        slow) streaming=all port=$SLOW_PORT jpeg=never ;;
        *) echo "no run named $work"; return ;;
    esac
    echo "--- $viewer, $work${3:+, $3}, $4"
    # (Not by "far": in the background that is a shell, which would be stopped in its stead.)
    "${THERE[@]}" ${COMPARE_QEMU:-qemu-system-x86_64} -nodefaults -machine pc,accel=kvm:tcg -m 1200 -vga std -display none -monitor none \
        -drive "format=raw,file=$W/film.img,if=floppy" -device "loader,file=$W/$film.raw,addr=0x1000000,force-raw=on" \
        -device "loader,addr=0xfffff0,data=$frames,data-len=4" \
        -spice "addr=$HOST,port=$PORT,disable-ticketing=on,streaming-video=$streaming,jpeg-wan-compression=$jpeg" > "$RUN.qemu.log" 2>&1 &
    QEMU=$!
    for _ in $(seq 50); do far ss -Hltn "sport = :$PORT" | grep -q . && break; sleep 0.1; done
    kill -0 "$QEMU" 2> /dev/null || { echo "the machine didn't start: $(tail -1 "$RUN.qemu.log")"; return; }
    sleep 2
    case "$viewer" in
        rustytsc)
            printf "full address:s:spice://$HOST:$port\nscreen mode id:i:1\n$ask${COMPARE_SETTINGS:-}" > "$W/compare.rustytsc"
            "$REL/rustytsc-session" "$W/compare.rustytsc" --trust-file --renderer=shm ${COMPARE_SESSION_ARGS:-} < /dev/null > "$RUN.viewer.log" 2>&1 & ;;
        remote-viewer) remote-viewer "spice://$HOST:$port" > "$RUN.viewer.log" 2>&1 & ;;
        remmina)
            printf "[remmina]\nname=compare\nprotocol=SPICE\nserver=$HOST:$port\n$asked" > "$W/compare.remmina"
            remmina -c "$W/compare.remmina" > "$RUN.viewer.log" 2>&1 & ;;
    esac
    VIEWER=$!
    if where=$("$W/watch" locate 2> "$RUN.watch.err"); then
        read -r _ ox oy _ scale _ ax ay <<< "$where"
        # (A click: a viewer that types only where it was clicked into is.)
        timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" "$ax" "$ay" > /dev/null 2>&1
        sleep 2
        c0=$(cpu $VIEWER) s0=$(cpu "$SWAY_PID") b0=$(sent) t0=$(now_ms)
        "$W/watch" run "$SECONDS_EACH" "$keys" > "$RUN.watch.txt" 2>> "$RUN.watch.err"
        c1=$(cpu $VIEWER) s1=$(cpu "$SWAY_PID") b1=$(sent) t1=$(now_ms)
        result="viewer=${COMPARE_NAME:-$viewer} work=$work${3:+ link=$3} scale=$scale cpu_ms=$(( c1 - c0 )) compositor_ms=$(( s1 - s0 )) wall_ms=$(( t1 - t0 )) connected_ms=$(( t1 - t0 )) bytes=$(( b1 - b0 ))"
        result="$result $(grep '^frames ' "$RUN.watch.txt" | cut -d' ' -f2-) $(grep '^keys ' "$RUN.watch.txt" | cut -d' ' -f2- | sed 's/median_ms/key_median_ms/; s/p90_ms/key_p90_ms/; s/worst_ms/key_worst_ms/')"
    else
        result="viewer=${COMPARE_NAME:-$viewer} work=$work${3:+ link=$3} failed=no-picture"
    fi
    grim -t ppm "$W/shot.ppm" 2> /dev/null && python3 "$ROOT/scripts/ppm2png.py" "$W/shot.ppm" "$RUN.png" > /dev/null 2>&1
    kill $VIEWER 2> /dev/null; wait $VIEWER 2> /dev/null; VIEWER=
    kill $QEMU 2> /dev/null; wait $QEMU 2> /dev/null; QEMU=
    echo "$result" | tee -a "$OUT/results.txt"
}
version() { dpkg-query -W -f '${Version}' "$1" 2> /dev/null; }
: > "$OUT/results.txt"
{
    echo "date=$(date +%Y-%m-%d) seconds=$SECONDS_EACH slow_kbit=$SLOW_KBIT"
    echo "machine=$(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2- | sed 's/^ //'), $(nproc) threads; $(uname -sr)"
    echo "rustytsc=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
    [ -n "${COMPARE_QEMU:-}" ] && echo "server=$COMPARE_QEMU" || echo "server=QEMU $(version qemu-system-x86) with libspice-server $(version libspice-server1t64 || version libspice-server1)"
    echo "others=remote-viewer $(version virt-viewer) and rustytsc with spice-client-glib $(version libspice-client-glib-2.0-8), sway $(version sway)"
} > "$OUT/conditions.txt"
SPICE_PLUGIN=$(ls /usr/lib/*/remmina/plugins/remmina-plugin-spice.so 2> /dev/null)
[[ " $VIEWERS " == *" remmina "* ]] && [ -z "$SPICE_PLUGIN" ] && echo "remmina: its SPICE plugin isn't here: left out"
for link in ${LINKS:-""}; do
[ -n "$link" ] && { link "$link" || { stop; exit 2; }; }
for n in $(seq "$REPEAT"); do
for work in $WORK; do
    for viewer in $VIEWERS; do
        case "$viewer" in
            rustytsc) ;;
            remote-viewer) command -v remote-viewer > /dev/null || { echo "remote-viewer: not here: left out"; continue; } ;;
            remmina) [ -n "$SPICE_PLUGIN" ] || continue ;;
            *) echo "no viewer named $viewer (rustytsc, remote-viewer, remmina)"; continue ;;
        esac
        run "$viewer" "$work" "$link" "$n"
    done
done
done
done
TABLE=table; [ -n "$LINKS" ] || [ "$REPEAT" -gt 1 ] && TABLE=medians
python3 "$ROOT/tests/compare/summary.py" $TABLE "$OUT/results.txt" "$OUT/conditions.txt" | sed 's/(gtk-vnc)/(spice-gtk)/; s/(libvncclient)/(spice-gtk)/' | tee "$OUT/summary.md"
echo
echo "the figures, each run's logs and a picture of each: $OUT"
