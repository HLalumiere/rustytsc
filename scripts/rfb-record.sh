#!/usr/bin/env bash
# Record what real VNC servers send, for the RFB crate's replay test: each file in
# crates/rfb/tests/streams is one server's side of one session, to the byte, and
# streams.txt says what picture it must give. `cargo test -p rfb` replays them, so a
# decoder that changes what it draws is caught where no VNC server runs.
#
#   scripts/rfb-record.sh        records them all anew, and writes streams.txt
#
# The servers are TigerVNC's Xvnc on a small display of its own and x11vnc serving that
# display, on this machine alone; the scene is a plaid root, a window with text and a
# fractal. Nothing of this machine is in a recording but the servers' own bytes: the
# desktop's name is given, and the script stops if it finds the machine's or the
# user's name in a file. Sessions inside TLS or RSA-AES can't be replayed (their keys
# are new each time), so these sign in with VNC authentication or not at all.
#
# Needs what scripts/rfb-servers.sh needs, ffmpeg and ffplay included.
set -u
cd "$(dirname "$0")/.."
display="${RFB_DISPLAY:-79}"
port=$((5900 + display))
port2=$((port + 100))
dest="crates/rfb/tests/streams"
dir="$(mktemp -d)"
# The new recordings, until all of them are there: a run that fails leaves the old ones.
new="$dir/streams"
pids=()
cleanup() {
    for pid in "${pids[@]:-}"; do [ -n "$pid" ] && kill "$pid" 2>/dev/null; done
    rm -rf "$dir"
}
trap cleanup EXIT
for tool in Xtigervnc x11vnc vncpasswd ffmpeg ffplay xmessage xsetroot xrandr xdpyinfo; do
    command -v "$tool" >/dev/null 2>&1 || { echo "needs $tool"; exit 1; }
done

bash scripts/cargo.sh build -q -p rfb --features testserver --example probe || exit 1
probe="${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug/examples/probe"
mkdir -p "$new"
lines=()
export DISPLAY=":$display"

# scene: the display as every recording finds it.
xvnc_pid=""
scene() {
    [ -n "$xvnc_pid" ] && { kill "$xvnc_pid" 2>/dev/null; wait "$xvnc_pid" 2>/dev/null; }
    Xtigervnc ":$display" -rfbport "$port" -localhost=1 -geometry 320x240 -depth 24 -desktop "recorded desktop" -noreset -SecurityTypes None >"$dir/xvnc.log" 2>&1 &
    xvnc_pid=$!; pids+=("$xvnc_pid")
    for _ in $(seq 50); do xdpyinfo >/dev/null 2>&1 && break; sleep 0.1; done
    kill -0 "$xvnc_pid" 2>/dev/null || { echo "Xvnc didn't start:"; tail -5 "$dir/xvnc.log"; exit 1; }
    xsetroot -mod 5 7 -fg '#a03020' -bg '#205080'
    xsetroot -cursor_name left_ptr
    xmessage -geometry 180x70+10+160 -buttons one:11,two:22 "Some text, for the encodings." >/dev/null 2>&1 &
    pids+=($!)
    picture
}
# The fractal: many colours, which RRE and Hextile spell out pixel by pixel.
picture_pid=""
picture() {
    SDL_VIDEODRIVER=x11 ffplay -loglevel error -noborder -left 210 -top 10 "$dir/picture.png" >/dev/null 2>&1 &
    picture_pid=$!; pids+=("$picture_pid")
    sleep 1.5
}
no_picture() {
    kill "$picture_pid" 2>/dev/null; wait "$picture_pid" 2>/dev/null
    sleep 0.5
}
# record NAME PORT SIGN-IN ARGS...: one session, kept; meanwhile the root changes
# colour, so updates of a part of the screen follow the first picture. The picture at
# its end must be the one a new connection then reads, Raw (x11vnc, which looks at the
# screen from time to time, may be a change behind when the session falls silent):
# recorded again until it is. Through JPEG no two pictures are one, and none is compared.
record() {
    local name="$1" p="$2" sign_in="$3"; shift 3
    # (The new connection has the pointer as this one had it: drawn by the server, or
    # put where we clicked. Xvnc draws it into the picture of whoever didn't move it.)
    local pointer=""; [[ " $* " == *" --no-cursor "* ]] && pointer="--no-cursor"
    [[ " $* " =~ \ --click\ ([0-9]+,[0-9]+)\  ]] && pointer="$pointer --click ${BASH_REMATCH[1]}"
    local try out line still
    for try in 1 2 3 4; do
        (sleep 0.7; xsetroot -solid '#406080'; sleep 0.5; xsetroot -mod 3 9 -fg '#e0c040' -bg '#303030') &
        local changer=$!
        # shellcheck disable=SC2086
        out="$("$probe" "127.0.0.1:$p" $sign_in --quiet 1500 --record "$new/$name.bin" "$@" 2>&1)"
        wait "$changer"
        line="$(sed -n 's/^stream: //p' <<<"$out")"
        [ -n "$line" ] || { echo "no stream from $name:"; echo "$out" | sed 's/^/    /'; exit 1; }
        # shellcheck disable=SC2086
        still="$("$probe" "127.0.0.1:$p" $sign_in --quiet 700 --encodings 0 $pointer 2>&1 | sed -n 's/^picture: .* SHA-256 //p')"
        if [[ " $* " == *" --jpeg "* ]] || [ "${line##* }" = "$still" ]; then
            lines+=("$line")
            echo "recorded $line" | cut -c1-80
            return
        fi
        echo "$name: the picture at the end isn't the screen's yet; again"
    done
    echo "$name: no recording whose picture is the screen's"; exit 1
}

ffmpeg -loglevel error -y -f lavfi -i mandelbrot=size=80x100 -frames:v 1 "$dir/picture.png"
printf 'secret12\n' | vncpasswd -f >"$dir/passwd" 2>/dev/null

# Xvnc: each encoding on its own; Tight with the pointer's shape, a size of our asking
# and LastRect; JPEG inside Tight, as far as its first updates (it goes on for a while,
# sending the exact pixels after); RRE without the fractal.
scene
record xvnc-tight "$port" --allow-none --encodings 7 --click 60,60 --resize 400x300
scene
record xvnc-zrle "$port" --allow-none --encodings 16 --click 60,60
record xvnc-hextile "$port" --allow-none --encodings 5 --no-cursor
record xvnc-jpeg "$port" --allow-none --encodings 7 --jpeg 8 --no-cursor --frames 8
no_picture
record xvnc-rre "$port" --allow-none --encodings 2 --no-cursor
picture

# x11vnc (libvncserver's encoders), signed in to with VNC authentication: the pointer
# as pixels and a mask, and the display's own change of size.
x11() {
    env -u WAYLAND_DISPLAY -u XDG_SESSION_TYPE x11vnc -display ":$display" -rfbport "$port2" -localhost -rfbauth "$dir/passwd" -desktop "recorded desktop" \
        -forever -shared -xrandr -noxdamage -quiet >"$dir/x11vnc.log" 2>&1 &
    x11_pid=$!; pids+=("$x11_pid")
    sleep 0.5
    for _ in $(seq 50); do (exec 3<>"/dev/tcp/127.0.0.1/$port2") 2>/dev/null && break; sleep 0.1; done
}
x11
record x11vnc-zrle "$port2" "--password secret12" --encodings 16 --click 60,60
record x11vnc-hextile "$port2" "--password secret12" --encodings 5 --no-cursor
no_picture
record x11vnc-rre "$port2" "--password secret12" --encodings 2 --no-cursor
picture
(sleep 2.2; xrandr --output VNC-0 --mode 640x480 >/dev/null 2>&1) &
resizer=$!
record x11vnc-tight "$port2" "--password secret12" --encodings 7 --click 60,60 --quiet 3000
wait "$resizer"

# Nothing of this machine in what is kept.
for name in "$(hostname)" "${USER:-$(id -un)}"; do
    if grep -a -l -i -F -- "$name" "$new"/*.bin; then echo "\"$name\" is in a recording: none is kept"; exit 1; fi
done

{
    echo "# What real servers sent, replayed by \`cargo test -p rfb\` (src/replay_tests.rs)."
    echo "# Written by scripts/rfb-record.sh on $(date +%F), from $(Xtigervnc -version 2>&1 | grep -o 'Xvnc TigerVNC [0-9.]*' | head -1)"
    echo "# and x11vnc $(x11vnc -version 2>&1 | grep -o '[0-9]\+\.[0-9]\+\.[0-9]\+' | head -1). Each line: the file, the options the session had (the pointer's"
    echo "# shape asked for, Tight's JPEG quality), the desktop at the end, the whole updates,"
    echo "# and the SHA-256 of the picture at the end."
    printf '%s\n' "${lines[@]}"
} >"$new/streams.txt"
mkdir -p "$dest"
rm -f "$dest"/*.bin
mv "$new"/* "$dest"/ || exit 1
echo
du -ch "$dest"/*.bin | tail -1
