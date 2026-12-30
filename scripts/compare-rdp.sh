#!/usr/bin/env bash
# rustytsc's RDP sessions measured beside other clients, as scripts/compare-vnc.sh does
# VNC's: the same server, the same film, the same keys, one client after the other, with
# nobody at the keyboard and nothing on your desktop.
#
#   scripts/compare-rdp.sh [--windows HOST:PORT] [--seconds N] [--clients "NAME..."]
#                          [--runs "NAME..."] [--repeat N]
#
# With --windows the server is a Windows computer, at 1920x1080: a QEMU machine on this one
# (with a user network, whose port 3389 is forwarded to HOST:PORT). It shows a page this
# script serves (tests/compare/page.py), full screen in Edge, which the user opens there once,
# in an RDP session of its own, then disconnected (opened on the machine's own screen, Edge
# stays blank when the session moves to RDP):
#   msedge --kiosk http://10.0.2.2:8099 --edge-kiosk-type=fullscreen --disable-gpu --disable-features=CalculateNativeWinOcclusion
# Each client then takes over that session. The account and its password are asked for once,
# in the terminal. They go to the clients by pipes, but for Remmina, which reads its password
# from a file: encrypted as its own are, in memory (XDG_RUNTIME_DIR), and gone with the run.
# The computer's certificate isn't checked: only ever name a machine on this computer.
#
# Without it the server is FreeRDP's own (freerdp-shadow-cli, from vendor/FreeRDP), which shows
# an X display of 1280x720 as an RDP server does its desktop: over the graphics pipeline, in the
# codecs each client offers to take, at up to 60 frames a second. It isn't Windows: the
# figures compare the clients with one another, on this machine. The clients, each with the
# settings it starts with but for the sign-in and the size:
#   rustytsc      the release build's rustytsc-session
#   remmina       Remmina, where it and its RDP plugin are installed
#   xfreerdp      FreeRDP's X11 client, from vendor/FreeRDP too: on an Xwayland of its own,
#                 whose processor time is counted with the client's
#
# The runs, a connection each:
#   video   a film over the whole desktop (30 frames a second, every pixel new), and keys
#   text    a page of text scrolling by
#   quiet   nothing moves: the processor time of a session that waits, then keys
#
# What is measured, and how, is compare-vnc.sh's. --repeat makes each run so many times, in
# turn, and lays out the medians and the range. The figures go to local/compare
# (COMPARE_OUT); COMPARE_SESSION_ARGS adds arguments to rustytsc-session's, COMPARE_XFREERDP names
# another xfreerdp.
#
# Build first: scripts/cargo.sh build --release -p rustytsc-session. FreeRDP's two programs
# are built once, into ~/.cache/rustytsc/rdp-peers (two minutes; they need the X11
# development packages). The films are compare-vnc.sh's: run that once before.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
ARGS=("$@")
WINDOWS= SECONDS_EACH=10 CLIENTS="rustytsc remmina xfreerdp" WORK="video text quiet" REPEAT=1
while [ $# -gt 0 ]; do
    case "$1" in
        --windows) WINDOWS=$2; shift ;;
        --seconds) SECONDS_EACH=$2; shift ;;
        --clients) CLIENTS=$2; shift ;;
        --runs) WORK=$2; shift ;;
        --repeat) REPEAT=$2; shift ;;
        *) sed -n '2,/^set -u/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 2 ;;
    esac
    shift
done
case "$SECONDS_EACH$REPEAT" in *[!0-9]*) echo "--seconds and --repeat take whole numbers"; exit 2 ;; esac
[ "$SECONDS_EACH" -ge 8 ] && [ "$SECONDS_EACH" -le 40 ] || { echo "--seconds: 8 to 40 (the films are 51 seconds long)"; exit 2; }
prlimit --core=1:1 --pid $$
PEERS=$HOME/.cache/rustytsc/rdp-peers/build
SHADOW=$PEERS/server/shadow/cli/freerdp-shadow-cli XFREERDP=${COMPARE_XFREERDP:-$PEERS/client/X11/xfreerdp}
if [ ! -x "$SHADOW" ] || [ ! -x "$XFREERDP" ]; then
    echo "building FreeRDP's shadow server and xfreerdp (once; the log: $PEERS.log)"
    mkdir -p "$PEERS" && cmake -S "$ROOT/vendor/FreeRDP" -B "$PEERS" -G Ninja -DCMAKE_BUILD_TYPE=Release \
        -DWITH_SERVER=ON -DWITH_SHADOW=ON -DWITH_CLIENT=ON -DWITH_X11=ON -DWITH_WAYLAND=OFF -DWITH_CLIENT_SDL=OFF -DWITH_SAMPLE=OFF -DWITH_PROXY=OFF \
        -DWITH_FFMPEG=ON -DWITH_SWSCALE=ON -DWITH_MANPAGES=OFF -DBUILD_TESTING=OFF -DWITH_KRB5=OFF -DWITH_AAD=OFF -DWITH_WEBVIEW=OFF \
        -DWITH_SMARTCARD_PCSC=OFF -DWITH_FUSE=OFF -DWITH_CUPS=OFF -DWITH_CCACHE=OFF -DWITH_PAM=OFF -DCHANNEL_URBDRC=OFF > "$PEERS.log" 2>&1 &&
        ninja -C "$PEERS" >> "$PEERS.log" 2>&1 || { echo "they didn't build: $(tail -1 "$PEERS.log")"; exit 2; }
fi
[[ -z $WINDOWS || $WINDOWS =~ ^(127\.0\.0\.1|localhost):[0-9]+$ ]] || { echo "--windows: a machine on this computer, 127.0.0.1:PORT"; exit 2; }
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ -n "$WINDOWS" ] || exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "${ARGS[@]}"
    # (The run has no terminal: asked here, and handed on by its stdin.)
    read -r -p "Windows account: " ACCOUNT < /dev/tty && read -r -s -p "Password (not shown): " PASSWORD < /dev/tty && echo || exit 2
    [ -n "$ACCOUNT" ] && [ -n "$PASSWORD" ] || { echo "both are needed"; exit 2; }
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "${ARGS[@]}" < <(printf '%s\n%s\n' "$ACCOUNT" "$PASSWORD")
fi
ACCOUNT=compare PASSWORD=compare
[ -n "$WINDOWS" ] && { IFS= read -r ACCOUNT && IFS= read -r PASSWORD || exit 2; }
exec < /dev/null

REL=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/release
CLIPS=$HOME/.cache/rustytsc/compare
OUT=${COMPARE_OUT:-$ROOT/local/compare/$(date +%Y-%m-%d_%H%M%S)-rdp}
PORT=24990 XDISPLAY=94 LOCAL=95
W=$(mktemp -d /tmp/rt-compare-rdp.XXXXXX) || exit 2
source "$ROOT/tests/smoke/headless-sway.sh"
SIZE=1280x720 HOST=127.0.0.1 SECURITY=tls PAGE_PORT=8099
if [ -n "$WINDOWS" ]; then
    SIZE=1920x1080 HOST=${WINDOWS%:*} PORT=${WINDOWS##*:} SECURITY=nla
    # (rustytsc keeps its window within 85 % of the screen.)
    SWAY_W=2400 SWAY_H=1400
fi
for tool in Xtigervnc Xwayland ffplay xsetroot gcc wayland-scanner python3 swaymsg grim ss; do command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }; done
[ -z "$WINDOWS" ] || for tool in ffmpeg openssl xxd; do command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }; done
[ -x "$REL/rustytsc-session" ] || { echo "no release build: scripts/cargo.sh build --release -p rustytsc-session"; exit 2; }
[ -s "$CLIPS/video-3.mkv" ] && [ -s "$CLIPS/text-3.mkv" ] || { echo "no films: scripts/compare-vnc.sh makes them"; exit 2; }

PIDS=() CLIENT=() FILM= ANSWER= GIVEN_UP=
# Without XTest (libxtst-dev when it was built) the server passes no key on.
KEYS=1; [ -z "$WINDOWS" ] && grep -q "^X11_Xtst_LIB:FILEPATH=.*NOTFOUND" "$PEERS/CMakeCache.txt" && { KEYS=; echo "the server was built without XTest: no time from a key to its picture"; }
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" $FILM $ANSWER "${CLIENT[@]}" "${PIDS[@]}" 2> /dev/null
    smoke_stop_sway
    rm -rf "${W:?}" "${SECRET:-/nonexistent}"
}
trap 'echo "interrupted"; stop; exit 130' INT TERM HUP
trap stop EXIT
mkdir -p "$OUT" "$W/server" || exit 2

smoke_build_helpers || exit 2
SC_XML=$(ls -d "$HOME"/.cargo/registry/src/*/wayland-protocols-wlr-*/wlr-protocols/unstable/wlr-screencopy-unstable-v1.xml 2> /dev/null | head -1)
(
    cd "$W" &&
        wayland-scanner client-header "$SC_XML" sc-client.h && wayland-scanner private-code "$SC_XML" sc-protocol.c &&
        gcc -O2 -Wall -Wno-unused-parameter -I. -o watch "$ROOT/tests/compare/watch.c" vk-protocol.c sc-protocol.c $(pkg-config --cflags --libs wayland-client) &&
        gcc -O2 -Wall -o answer "$ROOT/tests/compare/answer.c" $(pkg-config --cflags --libs x11) &&
        gcc -O2 -Wall -o xfocus "$ROOT/tests/compare/xfocus.c" $(pkg-config --cflags --libs x11)
) || { echo "the helpers didn't build (tests/compare/watch.c, answer.c, xfocus.c)"; exit 2; }
# This machine's GPU, for the desktop and the clients: what they draw with it isn't the
# processor's work, as on a real desktop.
SMOKE_RENDERER=gles2 smoke_start_sway <<CFG || { stop; exit 2; }
for_window [shell=".*"] floating enable, move position 0 0
for_window [app_id="(?i)remmina"] resize set $(( SWAY_W - 40 )) $(( SWAY_H - 40 )), move position 0 0
CFG
smoke_watchdog 1800
SWAY_PID=$(pgrep -f "sway -d -c $W/sway.cfg" | head -1)
on_x() { env -u WAYLAND_DISPLAY DISPLAY=":$XDISPLAY" "$@"; }
if [ -z "$WINDOWS" ]; then
env -u WAYLAND_DISPLAY Xtigervnc ":$XDISPLAY" -rfbport 0 -rfbunixpath "$W/vnc" -geometry 1280x720 -depth 24 -SecurityTypes None -noreset > "$W/x.log" 2>&1 &
PIDS+=($!)
for _ in $(seq 50); do on_x xsetroot -solid '#205080' 2> /dev/null && break; sleep 0.1; done
on_x xsetroot -solid '#205080' || { echo "the X display didn't start:"; tail -3 "$W/x.log"; exit 2; }
# (No sign-in, and this machine only.)
env -u WAYLAND_DISPLAY DISPLAY=":$XDISPLAY" XDG_CONFIG_HOME="$W/server" "$SHADOW" /bind-address:127.0.0.1 "/port:$PORT" -auth /sec:tls /max-frame-rate:60 > "$OUT/server.log" 2>&1 &
PIDS+=($!)
for _ in $(seq 100); do ss -Hltn "sport = :$PORT" | grep -q . && break; sleep 0.1; done
ss -Hltn "sport = :$PORT" | grep -q . || { echo "the server didn't start:"; tail -3 "$OUT/server.log"; exit 2; }
else
    KEYS=1
    for film in video text; do
        [ -s "$CLIPS/$film-page.mp4" ] || ffmpeg -loglevel error -y -i "$CLIPS/$film-3.mkv" -vf format=yuv420p -c:v libx264 -preset veryfast -crf 12 -g 30 -movflags +faststart "$CLIPS/$film-page.tmp.mp4" < /dev/null &&
            { [ -s "$CLIPS/$film-page.mp4" ] || mv "$CLIPS/$film-page.tmp.mp4" "$CLIPS/$film-page.mp4"; } || { echo "the film for the page couldn't be made"; exit 2; }
        ln -s "$CLIPS/$film-page.mp4" "$W/$film.mp4"
    done
    echo quiet > "$W/state"
    python3 -I "$ROOT/tests/compare/page.py" "$PAGE_PORT" "$W" > "$OUT/page.log" 2>&1 &
    PIDS+=($!)
    echo "waiting for the page: in an RDP session to that computer, Win+R, then:"
    echo "    msedge --kiosk http://10.0.2.2:$PAGE_PORT --edge-kiosk-type=fullscreen --disable-gpu --disable-features=CalculateNativeWinOcclusion"
    for _ in $(seq 1200); do grep -q "^page: " "$OUT/page.log" && break; sleep 0.5; done
    grep -q "^page: " "$OUT/page.log" || { echo "nobody opened it: $(tail -1 "$OUT/page.log")"; exit 2; }
    echo "the page is open"
    others() { ss -Htn state established "dport = :$PORT" | grep -q .; }
    others && echo "disconnect that session now (close its window): it starts then"
    while others; do sleep 1; done
    sleep 5
    # Remmina's own way to keep a password: 3DES, by a key in its preferences.
    SECRET=$(mktemp -d "${XDG_RUNTIME_DIR:?}/compare.XXXXXX") || exit 2
    KEY=$(openssl rand -hex 32)
    mkdir -p "$XDG_CONFIG_HOME/remmina" && printf '[remmina_pref]\nsecret=%s\n' "$(printf '%s' "$KEY" | xxd -r -p | base64 -w0)" > "$XDG_CONFIG_HOME/remmina/remmina.pref"
    SEALED=$(printf '%s' "$PASSWORD" | python3 -I -c 'import sys; b = sys.stdin.buffer.read(); sys.stdout.buffer.write(b + bytes(8 - len(b) % 8))' |
        openssl enc -des-ede3-cbc -nopad -K "${KEY:0:48}" -iv "${KEY:48:16}" | base64 -w0) || { echo "openssl couldn't seal the password for Remmina"; exit 2; }
fi

# cpu PID...: the processor time so far of those processes and what they started, in ms.
cat > "$W/cpu.py" <<'PY'
import os, sys
stat = {}
for p in filter(str.isdigit, os.listdir("/proc")):
    try:
        f = open("/proc/%s/stat" % p).read().rsplit(")", 1)[1].split()
        stat[int(p)] = (int(f[1]), sum(map(int, f[11:15])))
    except (OSError, IndexError):
        pass
want, grew = {int(a) for a in sys.argv[1:]}, True
while grew:
    more = {p for p, (parent, _) in stat.items() if parent in want} - want
    want |= more
    grew = bool(more)
print(sum(stat[p][1] for p in want if p in stat) * 1000 // os.sysconf("SC_CLK_TCK"))
PY
cpu() { python3 "$W/cpu.py" "$@"; }
sent() { ss -Htin state established "$([ -n "$WINDOWS" ] && echo dport || echo sport) = :$PORT" | grep -oE "$([ -n "$WINDOWS" ] && echo bytes_received || echo bytes_sent):[0-9]+" | awk -F: '{ n += $2 } END { print n + 0 }'; }
now_ms() { date +%s%3N; }

# start_client CLIENT: it, connecting (its processes in CLIENT); stop_client: it goes.
start_client() {
    local client=$1
    case "$client" in
        rustytsc)
            printf 'full address:s:%s:%s\nscreen mode id:i:1\nauthentication level:i:0\nenablecredsspsupport:i:%s\n' "$HOST" "$PORT" "$([ -n "$WINDOWS" ] && echo 1 || echo 0)" > "$W/compare.rdp"
            # shellcheck disable=SC2086
            "$REL/rustytsc-session" "$W/compare.rdp" "/w:${SIZE%x*}" "/h:${SIZE#*x}" --trust-file --credentials-fd=9 ${COMPARE_SESSION_ARGS:-} 9< <(printf '%s\n%s\n' "$ACCOUNT" "$PASSWORD") < /dev/null > "$RUN.client.log" 2>&1 &
            CLIENT=($!) ;;
        remmina)
            local file=$W/compare.remmina
            [ -n "$WINDOWS" ] && file=$SECRET/compare.remmina
            printf '[remmina]\nname=compare\nprotocol=RDP\nserver=%s:%s\nusername=%s\nsecurity=%s\ncert_ignore=1\nresolution_mode=0\nresolution_width=%s\nresolution_height=%s\n%s' \
                "$HOST" "$PORT" "$ACCOUNT" "$SECURITY" "${SIZE%x*}" "${SIZE#*x}" "${SEALED:+password=$SEALED
}" > "$file"
            remmina -c "$file" > "$RUN.client.log" 2>&1 &
            CLIENT=($!) ;;
        xfreerdp)
            # (Its own Xwayland, larger than the desktop: with no window manager there.)
            Xwayland ":$LOCAL" -geometry "${SWAY_W}x$SWAY_H" -noreset > "$RUN.xwayland.log" 2>&1 &
            CLIENT=($!)
            for _ in $(seq 50); do [ -S "/tmp/.X11-unix/X$LOCAL" ] && break; sleep 0.1; done
            env -u WAYLAND_DISPLAY DISPLAY=":$LOCAL" XDG_CONFIG_HOME="$W/server" "$XFREERDP" /args-from:stdin \
                < <(printf '%s\n' "/v:$HOST:$PORT" "/u:$ACCOUNT" "/p:$PASSWORD" "/sec:$SECURITY" /cert:ignore "/size:$SIZE") > "$RUN.client.log" 2>&1 &
            CLIENT+=($!) ;;
    esac
}
stop_client() {
    local p
    for (( p = ${#CLIENT[@]} - 1; p >= 0; p-- )); do kill "${CLIENT[$p]}" 2> /dev/null; done
    for p in "${CLIENT[@]}"; do
        for _ in $(seq 30); do kill -0 "$p" 2> /dev/null || break; sleep 0.1; done
        kill -9 "$p" 2> /dev/null; wait "$p" 2> /dev/null
    done
    CLIENT=()
}
# shown: the client shows the desktop's marks ("where"). Windows is tried up to six times
# (it may fail to bring its session back), but for a refused sign-in: again and again, that
# would lock the account.
shown() {
    local n
    for n in 1 2 3 4 5 6; do
        [ -n "$WINDOWS" ] && sleep 6
        where=$("$W/watch" locate 2>> "$RUN.watch.err") || where=$("$W/watch" locate 2>> "$RUN.watch.err") && return 0
        [ -n "$WINDOWS" ] && [ $n -lt 6 ] || return 1
        grep -aqE "LOGON_FAILURE|AUTHENTICATION_FAILED|LOCKED_OUT|WRONG_PASSWORD|credentials were not accepted" "$RUN.client.log" && { GIVEN_UP="$GIVEN_UP $client"; return 1; }
        echo "    no picture yet ($(grep -aoE "ERRCONNECT_[A-Z_]+" "$RUN.client.log" | tail -1)): again"
        stop_client
        # (Windows may hold on to a sign-in that failed for 20 s, and to all others with it.)
        sleep 25
        start_client "$client"
    done
}

# run CLIENT RUN N: a line of key=value in $OUT/results.txt.
run() {
    local client=$1 work=$2 film= keys=8 where result ox oy scale ax ay c0 s0 b0 t0 c1 s1 b1 t1 p x0 x1
    RUN=$OUT/$client-$work-$3
    case "$work" in
        video) film=$CLIPS/video-3.mkv ;;
        text) film=$CLIPS/text-3.mkv keys=0 ;;
        quiet) keys=15 ;;
        *) echo "no run named $work"; return ;;
    esac
    [ -n "$KEYS" ] || keys=0
    echo "--- $client, $work, $3"
    FILM=
    if [ -n "$WINDOWS" ]; then
        # (The film only once the client shows the page: a machine busy with it takes too long
        # over the sign-in.)
        echo quiet > "$W/state"
    elif [ -n "$film" ]; then
        # (Not by "on_x": in the background that is a shell, which would be stopped in its stead.)
        env -u WAYLAND_DISPLAY DISPLAY=":$XDISPLAY" SDL_VIDEODRIVER=x11 ffplay -loglevel error -noborder -left 0 -top 0 -an "$film" > "$RUN.film.log" 2>&1 &
        FILM=$!
        sleep 1
    fi
    [ -z "$WINDOWS" ] && { env -u WAYLAND_DISPLAY DISPLAY=":$XDISPLAY" "$W/answer" > /dev/null 2>&1 & ANSWER=$!; }
    start_client "$client"
    # (It asks for the account all the same, with nothing to check it: its OK.)
    [ "$client" = remmina ] && [ -z "$WINDOWS" ] && { sleep 3; timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 590 374 > /dev/null 2>&1; }
    if shown; then
        if [ -n "$WINDOWS" ] && [ "$work" != quiet ]; then
            echo "$work" > "$W/state"
            for _ in $(seq 40); do tail -1 "$OUT/page.log" | grep -q " $work playing" && break; sleep 0.5; done
            sleep 3
        fi
        read -r _ ox oy _ scale _ ax ay <<< "$where"
        # (Every client with a desktop of the same size, or they can't be compared.)
        [ "$scale" = "$(python3 -c "print('%.3f' % (${SIZE%x*} / 1280))")" ] || echo "    NOT THE SIZE ASKED FOR: a scale of $scale for $SIZE"
        timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" "$ax" "$ay" > /dev/null 2>&1
        [ "$client" = xfreerdp ] && env -u WAYLAND_DISPLAY DISPLAY=":$LOCAL" "$W/xfocus"
        sleep 2
        x0=0 x1=0; [ "$client" = xfreerdp ] && x0=$(cpu "${CLIENT[0]}")
        c0=$(cpu "${CLIENT[@]}") s0=$(cpu "$SWAY_PID") b0=$(sent) t0=$(now_ms)
        "$W/watch" run "$SECONDS_EACH" "$keys" > "$RUN.watch.txt" 2>> "$RUN.watch.err"
        c1=$(cpu "${CLIENT[@]}") s1=$(cpu "$SWAY_PID") b1=$(sent) t1=$(now_ms)
        [ "$client" = xfreerdp ] && x1=$(cpu "${CLIENT[0]}")
        result="viewer=$client work=$work xwayland_ms=$(( x1 - x0 )) scale=$scale cpu_ms=$(( c1 - c0 )) compositor_ms=$(( s1 - s0 )) wall_ms=$(( t1 - t0 )) connected_ms=$(( t1 - t0 )) bytes=$(( b1 - b0 ))"
        result="$result $(grep '^frames ' "$RUN.watch.txt" | cut -d' ' -f2-) $(grep '^keys ' "$RUN.watch.txt" | cut -d' ' -f2- | sed 's/median_ms/key_median_ms/; s/p90_ms/key_p90_ms/; s/worst_ms/key_worst_ms/')"
    else
        result="viewer=$client work=$work failed=no-picture"
        echo "    no picture of the desktop: $(tail -1 "$RUN.watch.err"); $(grep -av '^$' "$RUN.client.log" | tail -1)"
    fi
    grim -t ppm "$W/shot.ppm" 2> /dev/null && python3 "$ROOT/scripts/ppm2png.py" "$W/shot.ppm" "$RUN.png" > /dev/null 2>&1
    stop_client
    [ -n "$FILM" ] && { kill "$FILM" 2> /dev/null; wait "$FILM" 2> /dev/null; }
    [ -n "$ANSWER" ] && { kill "$ANSWER" 2> /dev/null; wait "$ANSWER" 2> /dev/null; }
    FILM= ANSWER=
    echo "$result" | tee -a "$OUT/results.txt"
    sleep 1
}
version() { dpkg-query -W -f '${Version}' "$1" 2> /dev/null; }
FREERDP=$("$XFREERDP" /version 2> /dev/null | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' | head -1)
: > "$OUT/results.txt"
{
    echo "date=$(date +%Y-%m-%d) seconds=$SECONDS_EACH"
    echo "machine=$(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2- | sed 's/^ //'), $(nproc) threads; $(uname -sr)"
    echo "rustytsc=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
    [ -n "$WINDOWS" ] && echo "server=Windows in QEMU on this computer, $SIZE" || echo "server=FreeRDP's shadow server $FREERDP, $SIZE"
    echo "others=xfreerdp $FREERDP on Xwayland $(version xwayland), Remmina $(version remmina) with libfreerdp $(version libfreerdp3-3 || version libfreerdp3-3t64), sway $(version sway)"
} > "$OUT/conditions.txt"
PLUGIN=$(ls /usr/lib/*/remmina/plugins/remmina-plugin-rdp.so 2> /dev/null)
[[ " $CLIENTS " == *" remmina "* ]] && [ -z "$PLUGIN" ] && echo "remmina: its RDP plugin isn't here: left out"
for n in $(seq "$REPEAT"); do
for work in $WORK; do
    for client in $CLIENTS; do
        case "$client" in
            rustytsc | xfreerdp) ;;
            remmina) [ -n "$PLUGIN" ] || continue ;;
            *) echo "no client named $client (rustytsc, remmina, xfreerdp)"; continue ;;
        esac
        [[ " $GIVEN_UP " == *" $client "* ]] && { echo "--- $client, $work, $n: left out: Windows refused its sign-in"; continue; }
        run "$client" "$work" "$n"
    done
done
done
TABLE=table; [ "$REPEAT" -gt 1 ] && TABLE=medians
python3 "$ROOT/tests/compare/summary.py" $TABLE "$OUT/results.txt" "$OUT/conditions.txt" | sed "s/(libvncclient)/(libfreerdp)/; s/1280×720/${SIZE/x/×}/" | tee "$OUT/summary.md"
echo
echo "the figures, each run's logs and a picture of each: $OUT"
