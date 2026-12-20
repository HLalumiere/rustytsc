#!/usr/bin/env bash
# End-to-end check with no Windows host (PLAN.md, testing §2): FreeRDP's Sample server,
# built from vendor/FreeRDP, and rustytsc-session in a tab's mode (--host-fd) driven by
# hostprobe, the test host without GTK. Checks that the session signs in, that pictures
# come through the shared buffers, that it follows a size change, and that its pointer
# reaches the server.
#
#   scripts/test-server.sh                the check
#   scripts/test-server.sh --build-only   only build the server (the live test runner uses it)
#   scripts/test-server.sh --build-rt-server
#                                         only build our own test server, rt-server
#                                         (tests/testserver/rt-server.c, tests/smoke/rt-server.sh)
#
# The Sample server speaks TLS without NLA and draws with RemoteFX or NSCodec surface
# bits, not the graphics pipeline: this covers the session's classic drawing path, its
# host protocol and input, not H.264. Its first run builds the server (a few minutes)
# into ~/.cache/rustytsc/test-server, apart from the product's FreeRDP.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SRC=$ROOT/vendor/FreeRDP
BUILD=$HOME/.cache/rustytsc/test-server
SERVER=$BUILD/server/Sample/sfreerdp-server
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
PORT=${PORT:-33890}
W=$(mktemp -d /tmp/rt-test-server.XXXXXX)

fail() { echo "FAIL: $*"; exit 1; }
pass() { echo "PASS: $*"; }
for tool in cmake ninja openssl python3; do
    command -v "$tool" > /dev/null || fail "$tool is missing (scripts/setup-wsl.sh installs the rest)"
done

if [ ! -x "$SERVER" ]; then
    echo "Building FreeRDP's Sample server (once)..."
    cmake -S "$SRC" -B "$BUILD" -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo \
        -DWITH_CLIENT=OFF -DWITH_CLIENT_COMMON=OFF -DWITH_CLIENT_CHANNELS=OFF \
        -DWITH_SERVER=ON -DWITH_SERVER_CHANNELS=ON -DWITH_SAMPLE=ON \
        -DWITH_SHADOW=OFF -DWITH_PROXY=OFF -DWITH_PLATFORM_SERVER=OFF -DWITH_X11=OFF -DWITH_WAYLAND=OFF \
        -DWITH_FFMPEG=OFF -DWITH_SWSCALE=OFF -DWITH_DSP_FFMPEG=OFF -DWITH_VIDEO_FFMPEG=OFF \
        -DWITH_MANPAGES=OFF -DBUILD_TESTING=OFF -DWITH_CUPS=OFF -DWITH_PULSE=OFF -DWITH_ALSA=OFF \
        -DWITH_OSS=OFF -DWITH_FUSE=OFF -DWITH_KRB5=OFF -DWITH_AAD=OFF -DWITH_WEBVIEW=OFF \
        -DWITH_SMARTCARD_PCSC=OFF -DWITH_CLIENT_SDL=OFF -DWITH_OPENH264=OFF -DWITH_CCACHE=OFF \
        -DWITH_CLANG_FORMAT=OFF -DWITH_INSTALL_CLIENT_DESKTOP_FILES=OFF > "$W/configure.log" 2>&1 \
        || { tail -30 "$W/configure.log"; fail "configuring the server"; }
    ninja -C "$BUILD" sfreerdp-server > "$W/build.log" 2>&1 || { tail -30 "$W/build.log"; fail "building the server"; }
fi
# rt-server: one C file against this tree's libraries and the headers of the source it was
# configured from, into a folder of its own (the tree stays as it is: a Sample may be
# running from it). The binary is named after what it is built from (the source, the
# libraries it links, the headers, the command), so another worktree's rt-server.c, or
# this tree rebuilt against another FreeRDP, gets a build of its own: seconds. The last
# line says which: "built: PATH".
if [ "${1:-}" = --build-rt-server ]; then
    RT_DIR=$HOME/.cache/rustytsc/rt-server
    RT_SRC=$ROOT/tests/testserver/rt-server.c
    FSRC=$(sed -n 's/^CMAKE_HOME_DIRECTORY:INTERNAL=//p' "$BUILD/CMakeCache.txt")
    [ -f "$FSRC/include/freerdp/freerdp.h" ] || FSRC=$SRC
    [ -f "$FSRC/include/freerdp/freerdp.h" ] || fail "no FreeRDP headers (git submodule update --init)"
    RT_ARGS=(-std=gnu11 -O1 -g -Wall -Wextra -Wno-deprecated-declarations "$RT_SRC"
        -I"$FSRC/include" -I"$FSRC/winpr/include" -I"$BUILD/include" -I"$BUILD/winpr/include"
        -L"$BUILD/libfreerdp" -L"$BUILD/winpr/libwinpr" -Wl,-rpath,"$BUILD/libfreerdp:$BUILD/winpr/libwinpr"
        -lfreerdp3 -lwinpr3)
    KEY=$( { sha256sum < "$RT_SRC"
             stat -L -c '%d %i %s %Y %n' "$BUILD/libfreerdp/libfreerdp3.so" "$BUILD/winpr/libwinpr/libwinpr3.so"
             git -C "$FSRC" rev-parse HEAD 2> /dev/null || true
             printf '%s\n' "${RT_ARGS[@]}"; } | sha256sum | cut -c1-16)
    RT_OUT=$RT_DIR/rt-server-$KEY
    if [ ! -x "$RT_OUT" ]; then
        mkdir -p "$RT_DIR"
        gcc -o "$RT_OUT.$$" "${RT_ARGS[@]}" > "$W/rt-build.log" 2>&1 \
            || { cat "$W/rt-build.log"; rm -f "$RT_OUT.$$"; fail "building rt-server"; }
        cat "$W/rt-build.log"
        # Moved into place whole: another run may build the same one at the same time.
        mv -f "$RT_OUT.$$" "$RT_OUT"
        # Builds of other sources, made over a week ago (one still wanted is made again).
        find "$RT_DIR" -maxdepth 1 -name 'rt-server-*' ! -name "rt-server-$KEY" -mtime +7 -delete 2> /dev/null || true
    fi
    rm -rf "$W"
    echo "built: $RT_OUT"
    exit 0
fi
if [ "${1:-}" = --build-only ]; then
    rm -rf "$W"
    echo "built: $SERVER"
    exit 0
fi
[ -x "$BIN/rustytsc-session" ] && [ -x "$BIN/examples/hostprobe" ] \
    || fail "build first: scripts/cargo.sh build -p rustytsc-session -p hostproto --examples"

# A throwaway certificate, accepted by its fingerprint (no question).
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$W/server.key" -out "$W/server.crt" -days 2 -subj /CN=localhost 2>/dev/null
FP=$(openssl x509 -in "$W/server.crt" -noout -fingerprint -sha256 | sed 's/.*=//' | tr 'A-Z' 'a-z')

# The server runs from its own folder: it loads its test icon from there.
(cd "$SRC/server/Sample" && \
    exec timeout 90 "$SERVER" --port="$PORT" --cert="$W/server.crt" --key="$W/server.key") > "$W/server.log" 2>&1 &
SERVER_PID=$!
trap 'kill $SERVER_PID 2>/dev/null; wait $SERVER_PID 2>/dev/null || true; [ -n "${KEEP:-}" ] || rm -rf "$W"' EXIT
for _ in $(seq 50); do
    (exec 3<>"/dev/tcp/127.0.0.1/$PORT") 2>/dev/null && break
    sleep 0.1
done

printf 'full address:s:127.0.0.1:%s\nusername:s:tester\nscreen mode id:i:1\n' "$PORT" > "$W/t.rdp"
# Any user name and password: the server has no NLA. hostprobe gives 1024x768, then
# 800x600 halfway, and moves the pointer to (10, 10) once a picture came.
timeout 60 setsid "$BIN/examples/hostprobe" "$BIN/rustytsc-session" 14 1024x768,800x600 --ppm "$W/last.ppm" -- \
    --cert-fingerprint="sha256:$FP" --credentials-fd=9 --trust-file "$W/t.rdp" \
    9< <(printf 'tester\ntest\n') < /dev/null > "$W/probe.log" 2>&1 || true

grep -q "signed in to the remote computer" "$W/probe.log" && pass "signed in" || { tail -20 "$W/probe.log"; fail "no sign-in"; }
frames=$(sed -n 's/^frames: \([0-9]*\),.*/\1/p' "$W/probe.log")
[ "${frames:-0}" -gt 0 ] && pass "$frames pictures through the shared buffers" || fail "no picture came"
grep -q "pool 2: .* 800x600" "$W/probe.log" && pass "a new pool at the new size (800x600)" || fail "no pool at 800x600"
grep -q "last picture 800x600: 100.0 % not black" "$W/probe.log" && pass "the last picture is 800x600 and fully drawn" \
    || { grep "last picture" "$W/probe.log"; fail "the last picture"; }
# The server draws its icon only where the client's pointer is, at (x + 10, y): seeing it
# at (20, 10) in the session's own picture means the move got there and back.
python3 - "$W/last.ppm" <<'PYEOF' && pass "the pointer reached the server (its icon is at (20, 10))" || fail "no icon where the pointer is"
import sys
d = open(sys.argv[1], "rb").read().split(b"\n", 3)
w, h = map(int, d[1].split())
px = d[3]
at = lambda x, y: px[(y * w + x) * 3:(y * w + x) * 3 + 3]
ground = at(w // 2, h // 2)
icon = sum(at(x, y) != ground for x in range(20, 50) for y in range(10, 70))
sys.exit(0 if icon > 200 else 1)
PYEOF
echo "all passed"
