#!/usr/bin/env bash
# Check the RFB crate against the VNC servers on this machine: TigerVNC's Xvnc, on a
# display of its own, and x11vnc serving that same display. Each case signs in one way
# or reads the screen through one encoding; a still screen must give one picture
# whatever the encoding. A server that isn't installed is skipped.
#
#   scripts/rfb-servers.sh [-v] [CASE...]     -v prints each probe's lines
#
# Then the extensions: the pointer's shape, the desktop's size and screens, keys by
# scancode and the keyboard's lights, the clipboard both ways, fences and updates that
# come with no request for each. And the session as the
# application will run it (the connection's thread behind remote::Backend): the same
# picture, input, the clipboard, the size, and updates no faster than they are shown.
# And the picture's quality following the link: a moving picture through a relay that
# slows the connection (the example "slow"), to a speed that changes under it.
# And a dead link: Xvnc stopped under a session, which gives the connection up and is
# back once the server goes on; and Xvnc ended, which ends the session.
#
# Needs: tigervnc-standalone-server (Xtigervnc, vncpasswd), x11vnc, openssl, xmessage,
# xsetroot, xrandr, xev; ffmpeg and ffplay for a picture of many colours and a moving
# one, and Python
# with GTK 4 (python3-gi, gir1.2-gtk-4.0) for an X client with a clipboard (else
# their cases are skipped).
# Everything listens on this machine alone, and is stopped at the end. Its lines are
# PASS, FAIL and SKIP, as the smoke scripts' (scripts/smoke.sh runs it with them).
set -u
cd "$(dirname "$0")/.."
verbose=0
[ "${1:-}" = "-v" ] && { verbose=1; shift; }
only=("$@")

display="${RFB_DISPLAY:-77}"
port=$((5900 + display))
port2=$((port + 100))
port3=$((port + 200))
dir="$(mktemp -d)"
pids=()
failed=0
passed=0
cleanup() {
    # shellcheck disable=SC2086
    [ -n "${pids[*]:-}" ] && stop ${pids[*]}
    rm -rf "$dir"
}
# stop PID...: end programs this script started and wait until they are gone, two seconds
# at most each: one that is still there then is killed. (A wait with no limit stood for
# 37 minutes in CI, until the job's time was up: ffplay was still there after its
# SIGTERM. Not seen again in 140 tries here; its handler calls exit(), which may wait for
# a lock the interrupted thread holds.) One that ended before is left alone: its number
# may be another program's by now.
stop() {
    local p
    for p in "$@"; do running "$p" && kill "$p" 2>/dev/null; done
    for p in "$@"; do
        for _ in $(seq 20); do running "$p" || break; sleep 0.1; done
        running "$p" && kill -9 "$p" 2>/dev/null
        wait "$p" 2>/dev/null
    done
    return 0
}
# running PID: a program this shell started, and which hasn't ended.
running() {
    local p
    for p in $(jobs -rp); do [ "$p" = "$1" ] && return 0; done
    return 1
}
trap cleanup EXIT

have() { command -v "$1" >/dev/null 2>&1; }
# missing WHAT VARIABLE: something this machine hasn't: a SKIP, or a FAIL where the
# variable says it has (CI's runner: scripts/smoke.sh --ci sets SMOKE_REQUIRE_*).
missing() {
    if [ -n "${!2:-}" ]; then failed=$((failed + 1)); echo "FAIL: $1, where $2 requires it"; else echo "SKIP: $1"; fi
}
if ! have Xtigervnc; then
    missing "no Xtigervnc (tigervnc-standalone-server): nothing checked" SMOKE_REQUIRE_XVNC
    exit "$failed"
fi

bash scripts/cargo.sh build -q -p rfb --features testserver --example probe --example backend --example slow || exit 1
probe="${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug/examples/probe"
backend="${probe%probe}backend"
slow="${probe%probe}slow"

wanted() {
    [ ${#only[@]} -eq 0 ] && return 0
    for c in "${only[@]}"; do [ "$c" = "$1" ] && return 0; done
    return 1
}
# case NAME: say which case the checks that follow belong to.
current=""
case_() { current="$1"; }
ok() { passed=$((passed + 1)); echo "PASS: $current: $1"; }
bad() { failed=$((failed + 1)); echo "FAIL: $current: $1"; [ -n "${2:-}" ] && echo "$2" | sed 's/^/        /'; }
# expect WHAT PATTERN OUTPUT: the probe's lines hold the pattern.
expect() { if grep -qE -- "$2" <<<"$3"; then ok "$1"; else bad "$1 (no line like: $2)" "$3"; fi; }
refuse() { if grep -qE -- "$2" <<<"$3"; then bad "$1 (a line like: $2)" "$3"; else ok "$1"; fi; }
# run ADDRESS-PORT ARGS...: one probe, its lines on stdout.
run() {
    local p="$1"; shift
    local out; out="$("$probe" "127.0.0.1:$p" --quiet 700 "$@" 2>&1)"
    [ "$verbose" = 1 ] && echo "$out" | sed 's/^/      | /' >&2
    echo "$out"
}
hash_of() { sed -n 's/^picture: .* SHA-256 //p' <<<"$1"; }
# session ADDRESS-PORT ARGS...: one session through the backend, its lines on stdout.
session() {
    local p="$1"; shift
    local out; out="$(timeout 60 "$backend" "127.0.0.1:$p" --quiet 700 "$@" 2>&1)"
    [ "$verbose" = 1 ] && echo "$out" | sed 's/^/      | /' >&2
    # (Kept for the end: this runs in a shell of its own, which can't count.)
    grep '^frame: ' <<<"$out" | sed "s/^/$current: /" >>"$dir/frames"
    echo "$out"
}

xvnc_pid=""
picture=1
picture_pid=""
# The picture's window takes the keyboard, and keeps it from the grave: away with it
# before keys are typed, and the keyboard back to the window under the pointer.
no_picture() {
    [ -n "$picture_pid" ] || return 0
    stop "$picture_pid"; picture_pid=""
    DISPLAY=":$display" python3 -I - <<'EOF'
import ctypes
x = ctypes.CDLL("libX11.so.6")
x.XOpenDisplay.restype = ctypes.c_void_p
d = ctypes.c_void_p(x.XOpenDisplay(None))
x.XSetInputFocus(d, 1, 1, 0)  # PointerRoot, RevertToPointerRoot, CurrentTime
x.XSync(d, 0)
EOF
    sleep 0.3
}
# picture_area: a sum of the colours where the picture goes.
picture_area() {
    ffmpeg -nostdin -loglevel error -f x11grab -draw_mouse 0 -video_size 400x300 -i ":$display.0+380,20" \
        -frames:v 1 -pix_fmt rgb24 -f md5 - 2>/dev/null
}
# picture_shown BEFORE: wait until the picture is on the screen, 30 seconds at most. The
# first ffplay on a fresh machine took 1.4 to 4.2 seconds on CI's (0.2 from then on), and
# the first encoding's picture was taken without it.
picture_shown() {
    local now i
    for ((i = 0; i < 150; i++)); do
        now="$(picture_area)"
        [ -n "$now" ] && [ "$now" != "$1" ] && return 0
        sleep 0.2
    done
    bad "ffplay's picture didn't show within 30 seconds"
}
# xvnc OPTIONS...: the server anew, with a still screen: a plaid root, a window with
# text and buttons, and a picture of many colours.
xvnc() {
    stop_xvnc
    Xtigervnc ":$display" -rfbport "$port" -localhost=1 -geometry 800x600 -depth 24 -desktop "probe desktop" -noreset "$@" >"$dir/xvnc.log" 2>&1 &
    xvnc_pid=$!; pids+=("$xvnc_pid")
    for _ in $(seq 50); do DISPLAY=":$display" xdpyinfo >/dev/null 2>&1 && break; sleep 0.1; done
    kill -0 "$xvnc_pid" 2>/dev/null || { echo "Xvnc didn't start:"; tail -5 "$dir/xvnc.log"; exit 1; }
    DISPLAY=":$display" xsetroot -mod 5 7 -fg '#a03020' -bg '#205080'
    message
    if [ "$picture" = 1 ] && have ffplay && [ -f "$dir/picture.png" ]; then
        local before; before="$(picture_area)"
        DISPLAY=":$display" SDL_VIDEODRIVER=x11 ffplay -loglevel error -noborder -left 380 -top 20 "$dir/picture.png" >/dev/null 2>&1 &
        picture_pid=$!; pids+=("$picture_pid")
        picture_shown "$before"
    fi
    sleep 1.5
}
stop_xvnc() {
    [ -n "$xvnc_pid" ] && { stop "$xvnc_pid"; xvnc_pid=""; }
}
message_pid=""
message() {
    DISPLAY=":$display" xmessage -geometry 500x200+60+330 -buttons one:11,two:22,three:33 -default three \
        "A window with some text in it, for the encodings to chew on." >/dev/null 2>&1 &
    message_pid=$!; pids+=("$message_pid")
}

have ffmpeg && ffmpeg -loglevel error -y -f lavfi -i mandelbrot=size=400x300 -frames:v 1 "$dir/picture.png"
printf 'secret12\n' | vncpasswd -f >"$dir/passwd" 2>/dev/null
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=localhost" -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" \
    -keyout "$dir/key.pem" -out "$dir/cert.pem" 2>/dev/null
openssl genrsa -out "$dir/rsa.pem" 2048 2>/dev/null
# An X client with a clipboard, for the cases that copy and paste.
cat >"$dir/clip.py" <<'EOF'
# The X clipboard, through GTK 4: "set TEXT SECONDS" holds it, "get" prints its text.
import sys
import gi
gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, GLib, Gtk
Gtk.init()
clip = Gdk.Display.get_default().get_clipboard()
loop = GLib.MainLoop()
if sys.argv[1] == "set":
    clip.set_content(Gdk.ContentProvider.new_for_bytes("text/plain;charset=utf-8", GLib.Bytes.new(sys.argv[2].encode())))
    GLib.timeout_add(int(float(sys.argv[3]) * 1000), loop.quit)
else:
    def done(c, result):
        try:
            print("got:", repr(c.read_text_finish(result)))
        except Exception as e:
            print("error:", e)
        loop.quit()
    GLib.timeout_add(300, lambda: clip.read_text_async(None, done) and False)
    GLib.timeout_add(5000, loop.quit)
loop.run()
EOF
clip() { env -u WAYLAND_DISPLAY DISPLAY=":$display" GDK_BACKEND=x11 python3 -I "$dir/clip.py" "$@" 2>/dev/null; }
gtk=0
python3 -I -c 'import gi; gi.require_version("Gtk", "4.0"); from gi.repository import Gtk' 2>/dev/null && gtk=1

# --- Xvnc, no sign-in: every encoding, one picture ---------------------------------
if wanted encodings; then
    case_ encodings
    xvnc -SecurityTypes None
    first=""
    for e in 0 2 5 16 7; do
        out="$(run "$port" --allow-none --encodings "$e")"
        expect "encoding $e signs in" "^signed in: RFB V3_8, None" "$out"
        h="$(hash_of "$out")"
        [ -z "$first" ] && first="$h"
        if [ -n "$h" ] && [ "$h" = "$first" ]; then ok "encoding $e gives the picture"; else bad "encoding $e gives another picture ($h, not $first)" "$out"; fi
    done
    out="$(run "$port" --allow-none)"
    if [ "$(hash_of "$out")" = "$first" ]; then ok "our own order of encodings gives the picture"; else bad "our own order gives another picture" "$out"; fi
    out="$(run "$port")"
    expect "None isn't taken unless allowed" "^ended: .*None" "$out"
fi

# --- Xvnc and x11vnc, JPEG inside Tight -------------------------------------------
# differ A.ppm B.ppm: "MEAN WORST" difference of the two pictures' colours.
differ() {
    python3 -I - "$1" "$2" <<'EOF'
import sys
def pixels(path):
    d = open(path, "rb").read()
    return d[d.index(b"255\n") + 4:]
a, b = pixels(sys.argv[1]), pixels(sys.argv[2])
assert len(a) == len(b) and a
diffs = [abs(x - y) for x, y in zip(a, b)]
print(f"{sum(diffs) / len(diffs):.3f} {max(diffs)}")
EOF
}
# lossy WHAT PORT ARGS...: the screen exact and through JPEG: nearly one picture.
lossy() {
    local what="$1" p="$2"; shift 2
    run "$p" "$@" --encodings 0 --ppm "$dir/exact.ppm" >/dev/null
    local out; out="$(run "$p" "$@" --encodings 7 --jpeg 8 --ppm "$dir/jpeg.ppm")"
    expect "$what: asked for JPEG, a picture follows" "^picture: [1-9]" "$out"
    local mean worst
    read -r mean worst <<<"$(differ "$dir/exact.ppm" "$dir/jpeg.ppm" 2>&1)"
    # Not the exact picture (JPEG was used), and near it (it was decoded right).
    if python3 -I -c "import sys; m = float(sys.argv[1]); sys.exit(0 if 0 < m < 2.5 else 1)" "${mean:-0}" 2>/dev/null; then
        ok "$what: the JPEG picture is near the exact one (mean difference $mean, worst $worst)"
    else
        bad "$what: the JPEG picture differs from the exact one by $mean on average (worst $worst)" "$out"
    fi
}
# repaired WHAT PORT ARGS...: a session that asked for JPEG, a moment after the picture
# came: what came as JPEG was asked for again, and the screen is the exact one to the
# bit (after lossy, which leaves the exact picture in exact.ppm).
repaired() {
    local what="$1" p="$2"; shift 2
    local out; out="$(session "$p" "$@" --jpeg 4 --repair 300 --ppm "$dir/repaired.ppm" wait:3000)"
    expect "$what: the still picture's JPEG is asked for again, exact" "^repair: asked for .* again, exact" "$out"
    expect "$what: and comes exact, all of it" "^repair: came exact in [0-9]+ bytes: nothing on screen is as JPEG left it" "$out"
    local same; same="$(differ "$dir/exact.ppm" "$dir/repaired.ppm" 2>&1)"
    if [ "$same" = "0.000 0" ]; then
        ok "$what: the picture is then the exact one, to the bit"
    else
        bad "$what: after the repair the picture differs from the exact one (mean and worst difference: $same)" "$out"
    fi
}
if wanted jpeg; then
    case_ jpeg
    if [ ! -f "$dir/picture.png" ] || ! have ffplay; then
        missing "jpeg: no ffmpeg and ffplay for a picture of many colours" SMOKE_REQUIRE_FFMPEG
    else
        xvnc -SecurityTypes None
        lossy Xvnc "$port" --allow-none
        repaired Xvnc "$port" --allow-none
        stop_xvnc
        expect "Xvnc says it sent JPEG" "Tight \(JPEG\)" "$(cat "$dir/xvnc.log")"
        if have x11vnc; then
            xvnc -SecurityTypes None
            env -u WAYLAND_DISPLAY -u XDG_SESSION_TYPE x11vnc -display ":$display" -rfbport "$port2" -localhost -rfbauth "$dir/passwd" -forever -shared -nocursor -noxdamage -quiet >"$dir/x11vnc.log" 2>&1 &
            x11=$!; pids+=("$x11")
            for _ in $(seq 50); do (exec 3<>"/dev/tcp/127.0.0.1/$port2") 2>/dev/null && break; sleep 0.1; done
            lossy x11vnc "$port2" --password secret12
            repaired x11vnc "$port2" --password secret12
            stop "$x11"
        fi
    fi
fi

# --- Xvnc, VNC authentication -----------------------------------------------------
if wanted vncauth; then
    case_ vncauth
    xvnc -SecurityTypes VncAuth -PasswordFile "$dir/passwd"
    out="$(run "$port" --password secret12)"
    expect "the right password signs in" "^signed in: RFB V3_8, VNC authentication.*not encrypted" "$out"
    expect "and a picture follows" "^picture: [1-9]" "$out"
    out="$(run "$port" --password wrong)"
    expect "the wrong password is refused with the server's words" "^ended: the server didn't accept the sign-in" "$out"
fi

# --- Xvnc as it comes (its own list of types), with a password ---------------------
if wanted default; then
    case_ default
    xvnc -PasswordFile "$dir/passwd"
    out="$(run "$port" --password secret12)"
    # TLSVnc before VNC authentication as it is: TLS without a certificate.
    expect "TigerVNC's own list signs in, inside TLS" "^signed in: RFB V3_8, VeNCrypt \(19\), TLSVnc \(258\), encrypted" "$out"
    [ "$verbose" = 1 ] || grep -E "^signed in" <<<"$out" | sed 's/^/        /'
fi

# --- Xvnc, VeNCrypt's X509 types --------------------------------------------------
if wanted x509; then
    case_ x509
    xvnc -SecurityTypes X509Vnc -PasswordFile "$dir/passwd" -X509Cert "$dir/cert.pem" -X509Key "$dir/key.pem"
    out="$(run "$port" --password secret12)"
    expect "a certificate nothing vouches for is shown" "^certificate: .*CN ?= ?localhost" "$out"
    expect "and not accepted on its own" "^ended: " "$out"
    out="$(run "$port" --password secret12 --trust)"
    expect "accepted by the user, X509Vnc signs in, encrypted" "^signed in: RFB V3_8, VeNCrypt.*X509Vnc.*, encrypted" "$out"
    expect "and a picture follows" "^picture: [1-9]" "$out"
    out="$(run "$port" --password secret12 --root "$dir/cert.pem")"
    refuse "with its authority among our roots nobody is asked" "^certificate:" "$out"
    expect "and it signs in" "^signed in: .*X509Vnc.*, encrypted" "$out"
    out="$(run "$port" --password wrong --trust)"
    expect "the wrong password inside TLS is refused" "^ended: the server didn't accept the sign-in" "$out"

    xvnc -SecurityTypes X509None -X509Cert "$dir/cert.pem" -X509Key "$dir/key.pem"
    out="$(run "$port" --allow-none --root "$dir/cert.pem")"
    expect "X509None signs in, encrypted" "^signed in: .*X509None.*, encrypted" "$out"
    expect "and a picture follows" "^picture: [1-9]" "$out"
fi

# --- Xvnc, the RSA-AES types ------------------------------------------------------
if wanted ra2; then
    case_ ra2
    xvnc -SecurityTypes RA2 -PasswordFile "$dir/passwd" -RSAKey "$dir/rsa.pem"
    out="$(run "$port" --password secret12)"
    expect "the server's key is shown" "^server key: 2048 bits" "$out"
    expect "and not accepted on its own" "^ended: " "$out"
    out="$(run "$port" --password secret12 --trust)"
    expect "accepted by the user, RA2 signs in, encrypted" "^signed in: RFB V3_8, RA2 .*, encrypted" "$out"
    expect "and a picture follows" "^picture: [1-9]" "$out"
    out="$(run "$port" --password wrong --trust)"
    expect "the wrong password is refused" "^ended: the server didn't accept the sign-in" "$out"

    xvnc -SecurityTypes RA2ne -PasswordFile "$dir/passwd" -RSAKey "$dir/rsa.pem"
    out="$(run "$port" --password secret12 --trust)"
    expect "RA2ne signs in, the session not encrypted" "^signed in: RFB V3_8, RA2ne .*not encrypted" "$out"
    expect "and a picture follows" "^picture: [1-9]" "$out"

    xvnc -SecurityTypes RA2_256 -PasswordFile "$dir/passwd" -RSAKey "$dir/rsa.pem"
    out="$(run "$port" --password secret12 --trust)"
    expect "the 256-bit variant alone: nothing of ours, and said so" "^ended: " "$out"
    [ "$verbose" = 1 ] || grep -E "^ended" <<<"$out" | sed 's/^/        /'
fi

# --- Xvnc, a key and a click ------------------------------------------------------
if wanted input; then
    case_ input
    # Without the picture: its window takes the keyboard for itself.
    picture=0
    xvnc -SecurityTypes None
    picture=1
    # A window that prints what reaches it. The pointer goes into it first: with no
    # window manager, the keys go where the pointer is.
    DISPLAY=":$display" xev -geometry 200x200+20+20 >"$dir/xev.log" 2>&1 &
    xev=$!; pids+=("$xev")
    sleep 0.7
    out="$(run "$port" --allow-none --click 120,130 --key 0xff0d)"
    sleep 0.3
    kill "$xev" 2>/dev/null
    seen="$(grep -A3 -E '^(Button|Key)(Press|Release) event' "$dir/xev.log")"
    expect "the click arrives where it was aimed" "^ButtonPress event" "$seen"
    expect "at that place, with the left button" "root:\(120,130\).*" "$(grep -A2 '^ButtonPress event' "$dir/xev.log")"
    expect "and is released" "^ButtonRelease event" "$seen"
    expect "the key arrives as Return" "keysym 0xff0d, Return" "$(grep -A3 '^KeyPress event' "$dir/xev.log")"
    expect "and is released" "^KeyRelease event" "$seen"
fi

# --- Xvnc, the pointer's shape ----------------------------------------------------
if wanted pointer; then
    case_ pointer
    xvnc -SecurityTypes None
    # (A still shape: the theme's "watch" turns, a new shape many times a second.)
    DISPLAY=":$display" xsetroot -cursor_name left_ptr
    out="$(run "$port" --allow-none)"
    expect "a pointer that isn't ours is the server's to draw: our own is hidden" "^pointer: 0×0" "$out"
    out="$(run "$port" --allow-none --click 300,300)"
    expect "once the pointer is where we put it, its shape comes, with alpha" "^pointer: [1-9][0-9]*×[1-9][0-9]*, pointing at [0-9]+,[0-9]+; [1-9][0-9]* pixels opaque, [1-9][0-9]* in part" "$out"
    expect "an update ends at its LastRect, and the next one is read" "^picture: [2-9]" "$out"
    out="$(run "$port" --allow-none --click 300,300 --no-cursor)"
    refuse "left to the server, no shape comes" "^pointer:" "$out"
    expect "and the picture does" "^picture: [1-9]" "$out"
fi

# --- Xvnc, the desktop's size and screens ------------------------------------------
if wanted size; then
    case_ size
    xvnc -SecurityTypes None
    out="$(run "$port" --allow-none)"
    expect "the screens come with the first picture" "^screens: Server, Done, 800×600: \[[0-9]+ at 0,0 800×600\]" "$out"
    expect "which confirms SetDesktopSize" "^confirmed: desktop size true" "$out"
    out="$(run "$port" --allow-none --resize 1024x700)"
    expect "our own size is taken" "^screens: Us, Done, 1024×700: \[[0-9]+ at 0,0 1024×700\]" "$out"
    expect "and the picture has it" "^desktop at the end: 1024×700" "$out"
    expect "as has the X display" "dimensions: +1024x700" "$(DISPLAY=":$display" xdpyinfo)"
    # The server's own change, while we look on.
    (sleep 0.8; DISPLAY=":$display" xrandr --output VNC-0 --mode 1280x720 >/dev/null 2>&1) &
    changer=$!
    out="$(run "$port" --allow-none --quiet 2500 --ppm "$dir/resized.ppm")"
    wait "$changer"
    expect "the server's change of size arrives" "^screens: Server, Done, 1280×720" "$out"
    expect "and the picture follows it" "^desktop at the end: 1280×720" "$out"
    exact="$(hash_of "$(run "$port" --allow-none --encodings 0)")"
    if [ -n "$exact" ] && [ "$(hash_of "$out")" = "$exact" ]; then ok "the picture after the change is the one a new connection reads"; else bad "the picture after the change differs from a new connection's" "$out"; fi
    xvnc -SecurityTypes None -AcceptSetDesktopSize=0
    out="$(run "$port" --allow-none --resize 1024x700)"
    expect "a server that doesn't allow it says so" "^screens: Us, Prohibited" "$out"
    expect "and the desktop stays as it was" "^desktop at the end: 800×600" "$out"
fi

# --- Xvnc, keys by scancode and the keyboard's lights ------------------------------
if wanted keys; then
    case_ keys
    picture=0
    # (Without RawKeyboard the server goes by the keysym and never looks at the scancode.)
    xvnc -SecurityTypes None -RawKeyboard=1
    picture=1
    DISPLAY=":$display" stdbuf -oL xev -geometry 200x200+20+20 >"$dir/xev.log" 2>&1 &
    xev=$!; pids+=("$xev")
    sleep 0.7
    out="$(run "$port" --allow-none --click 120,130 --scancode 0,0x1e)"
    expect "the server says it takes scancodes" "^confirmed: .*scancodes true" "$out"
    expect "and one is sent" "^pressed scancode 0x1e" "$out"
    run "$port" --allow-none --click 120,130 --scancode 0,0xe04d >/dev/null
    out="$(run "$port" --allow-none --click 120,130 --scancode 0xffe5,0x3a)"
    expect "the lights come at the start, all off" "^lights: scroll false, num false, caps false" "$out"
    expect "and again once Caps Lock is on" "^lights: scroll false, num false, caps true" "$out"
    out="$(run "$port" --allow-none --click 120,130 --scancode 0xffe5,0x3a)"
    expect "a new connection is told it is on" "^lights: scroll false, num false, caps true" "$out"
    expect "and that it is off again" "^lights: scroll false, num false, caps false" "$(tail -n +4 <<<"$out")"
    sleep 0.3
    kill "$xev" 2>/dev/null
    keys="$(grep -A3 '^KeyPress event' "$dir/xev.log")"
    expect "scancode 0x1e alone, with no keysym, is the key A" "keysym 0x61, a\)" "$keys"
    expect "scancode 0xe0 0x4d is the right arrow" "keysym 0xff53, Right\)" "$keys"
fi

# --- Xvnc, the clipboard both ways -------------------------------------------------
if wanted clipboard; then
    case_ clipboard
    if [ "$gtk" = 0 ]; then
        missing "clipboard: no Python with GTK 4 for an X client with a clipboard" SMOKE_REQUIRE_GI
    else
        xvnc -SecurityTypes None
        out="$(run "$port" --allow-none)"
        expect "the server says what its clipboard takes" "^confirmed: .*clipboard \[Text\] by request, peek, notify, provide" "$out"
        # An X client copies while we look on: we are told, ask, and get the text.
        (sleep 0.8; clip set "from the X side: ünïcode €
its second line" 2) &
        copier=$!
        out="$(run "$port" --allow-none --quiet 2500 --fetch)"
        wait "$copier"
        expect "we are told the server's clipboard holds text" "^clipboard holds: \[Text\]" "$out"
        expect "and get it when we ask, its lines ending as ours do" '^clipboard data: text Some\("from the X side: ünïcode €\\nits second line"\)' "$out"
        # We say ours holds text; an X client pastes: we are asked, and give it.
        (sleep 1.2; clip get >"$dir/pasted") &
        paster=$!
        out="$(run "$port" --allow-none --quiet 3000 --offer "from the probe: ünïcode €
its second line")"
        wait "$paster"
        expect "we say ours holds text" "^offered our clipboard" "$out"
        expect "the server asks for it when an X client pastes" "^clipboard asked for: \[Text\]" "$out"
        expect "and the X client gets our text" "^got: 'from the probe: ünïcode €\\\\nits second line'" "$(cat "$dir/pasted")"
    fi
fi

# --- Xvnc, the session behind remote::Backend ---------------------------------------
if wanted backend; then
    case_ backend
    xvnc -SecurityTypes None
    DISPLAY=":$display" xsetroot -cursor_name left_ptr
    exact="$(hash_of "$(run "$port" --allow-none)")"
    out="$(session "$port" --allow-none)"
    if [ -n "$exact" ] && [ "$(hash_of "$out")" = "$exact" ]; then ok "the session's picture is the connection's"; else bad "the session's picture differs from the connection's" "$out"; fi
    expect "the session ends when we end it" "^ended: by us" "$out"
    expect "it can change the size once the screens have come" "^could at the end: resize true, monitors true" "$out"
    expect "and counts what it read" "^counted: [1-9][0-9]* bytes in, [1-9][0-9]* rectangles in [1-9][0-9]* bytes, last as (Tight|ZRLE|Hextile|RRE|Raw|CopyRect), over TCP" "$out"
    # Input, as the session sends it: keys with their place and their name, characters
    # that have no key, the mouse and its wheel.
    no_picture
    DISPLAY=":$display" stdbuf -oL xev -geometry 200x200+20+20 >"$dir/xev.log" 2>&1 &
    xev=$!; pids+=("$xev")
    sleep 0.7
    out="$(session "$port" --allow-none click:120,130 key:0x1e,0x61 key:0x14d,0xff53 "type:é€" wheel:-120 locks:4 wait:400 locks:0)"
    expect "our Caps Lock is set on the server, by its lights" "^lights: 0b100" "$out"
    expect "and taken off again" "^lights: 0b000" "$(sed -n '/^our locks: 0/,$p' <<<"$out")"
    expect "the pointer's shape comes once it is where we put it" "^pointer: shape 1, [1-9][0-9]*×[1-9][0-9]*" "$out"
    sleep 0.3
    kill "$xev" 2>/dev/null
    keys="$(grep -A3 '^KeyPress event' "$dir/xev.log")"
    expect "a key arrives as what it types" "keysym 0x61, a\)" "$keys"
    expect "a key of the extended set too" "keysym 0xff53, Right\)" "$keys"
    expect "a character of Latin-1 without a key" "keysym 0xe9, eacute\)" "$keys"
    expect "and one beyond it" "keysym 0x10020ac, U20AC\)|keysym 0x20ac, EuroSign\)" "$keys"
    presses="$(grep -A3 '^ButtonPress event' "$dir/xev.log")"
    expect "the left button arrives" "button 1," "$presses"
    expect "a step of the wheel down is button 5" "button 5," "$presses"
    # A screen that changes all the time: no update is asked for while the picture
    # isn't shown, and one at the most while the last isn't acknowledged.
    ( while :; do DISPLAY=":$display" xsetroot -solid "#$(printf '%06x' $((RANDOM * 500 % 16777216)))"; sleep 0.05; done ) &
    changer=$!; pids+=("$changer")
    out="$(session "$port" --allow-none --quiet 300 hide:1200 hold:1200)"
    kill "$changer" 2>/dev/null; wait "$changer" 2>/dev/null
    expect "hidden, no update comes" "^hidden for 1200 ms: 0 frames came" "$out"
    expect "shown again, they do" "^and in the 1200 ms after: [1-9][0-9]* frames" "$(grep -A1 '^hidden' <<<"$out")"
    # (Xvnc's updates come as it has them: three may wait to be shown, and a fourth
    # comes when the oldest has waited a second.)
    expect "with frames not acknowledged, a few come and no more" "^nothing acknowledged for 1200 ms: [0-4] frames came" "$out"
    expect "acknowledged, they do" "^and in the 1200 ms after: [1-9][0-9]* frames" "$(grep -A1 '^nothing acknowledged' <<<"$out")"
    # The size.
    xvnc -SecurityTypes None
    out="$(session "$port" --allow-none resize:1024x700)"
    expect "our own size is taken" "^screens: Us, Done, 1024×700" "$out"
    expect "the session is told the desktop's new size" "^resized: 1024×700" "$out"
    exact="$(hash_of "$(run "$port" --allow-none)")"
    if [ -n "$exact" ] && [ "$(hash_of "$out")" = "$exact" ]; then ok "the picture after the change is the one a new connection reads"; else bad "the picture after the change differs from a new connection's" "$out"; fi
    xvnc -SecurityTypes None -AcceptSetDesktopSize=0
    out="$(session "$port" --allow-none resize:1024x700)"
    expect "a server that doesn't allow it says so" "^screens: Us, Prohibited" "$out"
    expect "and the session can't any more" "^could at the end: resize false, monitors false" "$out"
    # The clipboard, in Windows' form on our side.
    if [ "$gtk" = 0 ]; then
        missing "backend's clipboard: no Python with GTK 4 for an X client with a clipboard" SMOKE_REQUIRE_GI
    else
        (sleep 0.8; clip set "from the X side: ünïcode €
its second line" 2) &
        copier=$!
        out="$(session "$port" --allow-none --quiet 2500 --fetch)"
        wait "$copier"
        expect "the session is told the server's clipboard holds text" "^clipboard holds: \[13\]" "$out"
        expect "and gets it as Windows has text" '^clipboard data: format 13: Some\("from the X side: ünïcode €\\r\\nits second line\\0"\)' "$out"
        (sleep 1.2; clip get >"$dir/pasted") &
        paster=$!
        out="$(session "$port" --allow-none --quiet 3000 "offer:from the session: ünïcode €
its second line")"
        wait "$paster"
        expect "the server asks for ours when an X client pastes" "^clipboard asked for: format 13" "$out"
        expect "and the X client gets our text" "^got: 'from the session: ünïcode €\\\\nits second line'" "$(cat "$dir/pasted")"
    fi
    # Inside TLS, where a record holds more than one message.
    xvnc -SecurityTypes X509Vnc -PasswordFile "$dir/passwd" -X509Cert "$dir/cert.pem" -X509Key "$dir/key.pem"
    exact="$(hash_of "$(run "$port" --password secret12 --root "$dir/cert.pem")")"
    out="$(session "$port" --password secret12 --root "$dir/cert.pem")"
    expect "the sign-in's question reaches the session" "^asked: a password for VeNCrypt" "$out"
    expect "the session runs inside TLS" "^counted: .* over TLS" "$out"
    if [ -n "$exact" ] && [ "$(hash_of "$out")" = "$exact" ]; then ok "and its picture is the connection's"; else bad "inside TLS the session's picture differs from the connection's" "$out"; fi
    out="$(session "$port" --password secret12)"
    expect "a certificate nobody accepts ends it, in words" "^ended: the server's certificate wasn't accepted" "$out"
    out="$(session "$port" --password wrong --root "$dir/cert.pem")"
    expect "as does the wrong password" "^ended: the server didn't accept the sign-in" "$out"
fi

# --- Xvnc, fences and continuous updates -------------------------------------------
if wanted pacing; then
    case_ pacing
    xvnc -SecurityTypes None
    out="$(run "$port" --allow-none --fence)"
    expect "the server says it has fences and continuous updates" "^confirmed: .*fences true, continuous updates true" "$out"
    expect "our fence is answered, with its bytes and the flag we set" "^fence: answered in [0-9]+ ms with flags 0x1 and \"probe\"" "$out"
    # A screen that changes all the time.
    ( while :; do DISPLAY=":$display" xsetroot -solid "#$(printf '%06x' $((RANDOM * 500 % 16777216)))"; sleep 0.05; done ) &
    changer=$!; pids+=("$changer")
    out="$(run "$port" --allow-none --continuous --frames 12 --quiet 1500)"
    expect "the updates are switched on" "^updates as they come: on" "$out"
    expect "and come with no request for each" "^unasked: 11 updates came" "$out"
    kill "$changer" 2>/dev/null; wait "$changer" 2>/dev/null
    # (For a few seconds: the session ends once the screen is still.)
    ( for _ in $(seq 90); do DISPLAY=":$display" xsetroot -solid "#$(printf '%06x' $((RANDOM * 500 % 16777216)))"; sleep 0.05; done ) &
    changer=$!; pids+=("$changer")
    out="$(session "$port" --allow-none --quiet 300 wait:1000 hold:1200)"
    wait "$changer" 2>/dev/null
    expect "the session has its updates as the server has them" "^paced: updates come as the server has them" "$out"
    expect "and measures the trip there and back" "^there and back: [0-9]+ ms" "$out"
    expect "shown, they come one after the other" "^and in the 1200 ms after: [1-9][0-9]* frames" "$out"
    # Still again: what came unasked is the screen, as a request for all of it has it.
    sleep 0.3
    exact="$(hash_of "$(run "$port" --allow-none)")"
    out="$(session "$port" --allow-none wait:600)"
    if [ -n "$exact" ] && [ "$(hash_of "$out")" = "$exact" ]; then ok "the picture that came unasked is the screen's"; else bad "the picture that came unasked differs from the screen's" "$out"; fi
fi

# --- Xvnc through a slowed link: the picture's quality follows it -------------------
if wanted quality; then
    case_ quality
    if ! have ffplay; then
        missing "quality: no ffplay for a moving picture" SMOKE_REQUIRE_FFMPEG
    else
        xvnc -SecurityTypes None
        DISPLAY=":$display" SDL_VIDEODRIVER=x11 ffplay -loglevel error -noborder -left 40 -top 40 -f lavfi "mandelbrot=size=320x240:rate=15" >/dev/null 2>&1 &
        film=$!; pids+=("$film")
        sleep 1.5
        # (A session with a moving picture is never still: it ends when its time is up.)
        following=(--allow-none --follow 500 --quiet 0)
        steps() { grep '^quality: ' <<<"$1"; }
        # This machine's own link: exact. (A server that was slow for a moment may have
        # had the quality lowered; that brought nothing, and was taken back.)
        out="$(session "$port" "${following[@]}" wait:4000)"
        last="$(steps "$out" | tail -1)"
        if [ -z "$last" ] || grep -q '^quality: exact' <<<"$last"; then ok "on this machine's own link the pictures stay exact"; else bad "the quality went down on this machine's own link" "$out"; fi
        expect "and are named so" "^counted: .* last as Tight, over" "$out"
        # A link of 4 Mbit/s: an exact picture of this size takes a fifth of a second.
        echo 4000 >"$dir/kbit"
        "$slow" "$port3" "127.0.0.1:$port" 4000 "$dir/kbit" >"$dir/slow.log" 2>&1 &
        relay=$!; pids+=("$relay")
        for _ in $(seq 50); do grep -q listening "$dir/slow.log" 2>/dev/null && break; sleep 0.1; done
        out="$(session "$port3" "${following[@]}" wait:5000)"
        expect "through a link of 4 Mbit/s the quality goes down" "^quality: JPEG [0-9](, compression [0-9])?: the slowest update took [0-9]+ ms to arrive" "$out"
        expect "the pictures are JPEG from then on" "^counted: .* last as Tight, JPEG [0-9], over" "$out"
        kbit="$(sed -n 's/^link: \([0-9]*\) kbit.*/\1/p' <<<"$out")"
        if [ "${kbit:-0}" -ge 2500 ] && [ "${kbit:-0}" -le 6000 ]; then ok "the link's speed is measured ($kbit kbit/s)"; else bad "the link's speed: ${kbit:-none} kbit/s, on a link of 4000" "$out"; fi
        # The link becomes a fast one under the session: up again.
        ( sleep 5; echo 200000 >"$dir/kbit" ) &
        opener=$!; pids+=("$opener")
        out="$(session "$port3" "${following[@]}" wait:17000)"
        wait "$opener" 2>/dev/null
        expect "slow again, the quality goes down again" "^quality: JPEG .* the slowest update took [0-9]+ ms to arrive" "$out"
        if steps "$out" | awk '/slowest update took/ { down = 1 } down && /has time for more|to see/ { up = 1 } END { exit !up }'; then
            ok "and up once the link is a fast one ($(steps "$out" | tail -1 | sed 's/^quality: //; s/:.*//; s/, to see.*//'))"
        else
            bad "the quality didn't go up once the link was a fast one" "$out"
        fi
        kbit="$(sed -n 's/^link: \([0-9]*\) kbit.*/\1/p' <<<"$out")"
        if [ "${kbit:-0}" -gt 8000 ]; then ok "the link's speed follows ($kbit kbit/s)"; else bad "the link's speed: ${kbit:-none} kbit/s, on a link that was opened" "$out"; fi
        stop "$relay" "$film"
    fi
fi

# --- Xvnc that stands still, and one that goes: a dead link, and a server's end -----
if wanted reconnect; then
    case_ reconnect
    xvnc -SecurityTypes None
    exact="$(hash_of "$(run "$port" --allow-none)")"
    # Stopped (not ended): nothing comes from it and nothing is answered, as on a link
    # that died without a word. A second of nothing and the session asks; two more and
    # it gives the connection up and makes another, which the server takes (the kernel
    # does) and doesn't greet until it goes on, four seconds later.
    watching=(--allow-none --quiet 0 --keepalive 1000,2000 --reconnect 5)
    ( sleep 2; kill -STOP "$xvnc_pid"; sleep 7; kill -CONT "$xvnc_pid" ) &
    freezer=$!; pids+=("$freezer")
    out="$(session "$port" "${watching[@]}" wait:14000)"
    wait "$freezer" 2>/dev/null
    kill -CONT "$xvnc_pid" 2>/dev/null
    expect "a server that stands still is given up, and a new connection tried" "^reconnecting: attempt 1 of 5, since nothing came from the server for 3 seconds, nor when it was asked" "$out"
    expect "once it goes on, the session is back" "^reconnected: 800×600" "$out"
    refuse "in that one attempt" "^reconnecting: attempt 2 " "$out"
    if [ -n "$exact" ] && [ "$(hash_of "$out")" = "$exact" ]; then ok "and its picture is the screen's"; else bad "the picture after coming back differs from the screen's" "$out"; fi
    expect "it ends when we say, as ever" "^ended: by us" "$out"
    # A server that answers is left alone: quiet for six seconds, asked five times or
    # so, and nothing ends.
    out="$(session "$port" "${watching[@]}" wait:6000)"
    refuse "a quiet server that answers isn't given up" "^reconnecting: " "$out"
    # Ended (its desktop is gone): the session ends too, and nothing is tried.
    ( sleep 2; kill "$xvnc_pid" ) &
    ender=$!; pids+=("$ender")
    out="$(session "$port" "${watching[@]}" wait:8000)"
    wait "$ender" 2>/dev/null
    expect "a server that ends has ended the session" "^ended: the server hung up" "$out"
    refuse "and no new connection is tried" "^reconnecting: " "$out"
fi

# --- x11vnc, serving the same display ---------------------------------------------
if wanted x11vnc; then
    case_ x11vnc
    if ! have x11vnc; then
        missing "x11vnc: not installed" SMOKE_REQUIRE_X11VNC
    else
        xvnc -SecurityTypes None
        # (x11vnc gives up where it sees a Wayland session around it.)
        env -u WAYLAND_DISPLAY -u XDG_SESSION_TYPE x11vnc -display ":$display" -rfbport "$port2" -localhost -rfbauth "$dir/passwd" -forever -shared -nocursor -noxdamage -quiet >"$dir/x11vnc.log" 2>&1 &
        x11=$!; pids+=("$x11")
        for _ in $(seq 50); do (exec 3<>"/dev/tcp/127.0.0.1/$port2") 2>/dev/null && break; sleep 0.1; done
        first=""
        for e in 0 2 5 16 7; do
            out="$(run "$port2" --password secret12 --encodings "$e")"
            expect "encoding $e signs in" "^signed in: RFB V3_8, VNC authentication" "$out"
            h="$(hash_of "$out")"
            [ -z "$first" ] && first="$h"
            if [ -n "$h" ] && [ "$h" = "$first" ]; then ok "encoding $e gives the picture"; else bad "encoding $e gives another picture ($h, not $first)" "$out"; fi
        done
        out="$(run "$port2" --password wrong)"
        expect "the wrong password is refused" "^ended: the server didn't accept the sign-in" "$out"
        # The session behind remote::Backend: the picture, and keys by what they type
        # (this server takes no scancodes).
        exact="$(hash_of "$(run "$port2" --password secret12)")"
        out="$(session "$port2" --password secret12)"
        if [ -n "$exact" ] && [ "$(hash_of "$out")" = "$exact" ]; then ok "the session's picture is the connection's"; else bad "the session's picture differs from the connection's" "$out"; fi
        no_picture
        DISPLAY=":$display" stdbuf -oL xev -geometry 200x200+20+20 >"$dir/xev.log" 2>&1 &
        xev=$!; pids+=("$xev")
        sleep 0.7
        session "$port2" --password secret12 click:120,130 key:0x1e,0x61 "type:é" >/dev/null
        sleep 0.3
        kill "$xev" 2>/dev/null
        keys="$(grep -A3 '^KeyPress event' "$dir/xev.log")"
        expect "the session's key arrives by its keysym" "keysym 0x61, a\)" "$keys"
        expect "and a character without a key" "keysym 0xe9, eacute\)" "$keys"
        # (Gone before the next one wants its port.)
        stop "$x11"
        # The extensions as x11vnc has them: the pointer as pixels and a mask, and the
        # display's change of size.
        env -u WAYLAND_DISPLAY -u XDG_SESSION_TYPE x11vnc -display ":$display" -rfbport "$port2" -localhost -rfbauth "$dir/passwd" -forever -shared -xrandr -noxdamage -quiet >"$dir/x11vnc.log" 2>&1 &
        x11=$!; pids+=("$x11")
        for _ in $(seq 50); do (exec 3<>"/dev/tcp/127.0.0.1/$port2") 2>/dev/null && break; sleep 0.1; done
        running "$x11" || bad "x11vnc didn't start again" "$(tail -5 "$dir/x11vnc.log")"
        (sleep 1; DISPLAY=":$display" xrandr --output VNC-0 --mode 1024x768 >/dev/null 2>&1) &
        changer=$!
        out="$(run "$port2" --password secret12 --quiet 3000 --click 300,300)"
        wait "$changer"
        expect "the pointer's shape comes as pixels and a mask: no pixel in part" "^pointer: [1-9][0-9]*×[1-9][0-9]*, pointing at [0-9]+,[0-9]+; [1-9][0-9]* pixels opaque, 0 in part" "$out"
        expect "the display's change of size arrives" "^screens: Server, Done, 1024×768" "$out"
        expect "and the picture follows it" "^desktop at the end: 1024×768" "$out"
        expect "no scancodes for a server that never said it takes them" "^confirmed: .*scancodes false" "$out"
        expect "nor fences or updates unasked for one that has neither" "^confirmed: .*fences false, continuous updates false" "$out"
        kill "$x11" 2>/dev/null
    fi
fi

# Every frame of every session could be drawn: one that can't is the crate's own fault.
if [ -s "$dir/frames" ]; then case_ frames; bad "a session drew what can't be drawn" "$(cat "$dir/frames")"; fi

echo
echo "$passed passed, $failed failed"
[ "$failed" = 0 ]
