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
#                                         (tests/testserver, tests/smoke/rt-server.sh)
#
# The Sample server speaks TLS without NLA and draws with RemoteFX or NSCodec surface
# bits, not the graphics pipeline: this covers the session's classic drawing path, its
# host protocol and input, not H.264. It takes any account, so the copy built here
# listens on 127.0.0.1 only. Its first run builds the server (a few minutes)
# into ~/.cache/rustytsc/test-server, apart from the product's FreeRDP. Runs side by side
# (other worktrees, other smoke scripts) share that tree: the builds take turns
# (~/.cache/rustytsc/test-server.lock), and nothing is built while a run holds the lock
# but its own; servers start after it is let go.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SRC=$ROOT/vendor/FreeRDP
BUILD=$HOME/.cache/rustytsc/test-server
# FreeRDP's own build of the Sample, and the copy of it that is run (see below).
SAMPLE=$BUILD/server/Sample/sfreerdp-server
SERVER=$BUILD/rustytsc-loopback/sfreerdp-server
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
# Its own port (scripts/smoke.sh --check): the live runner's Sample is on 33890.
PORT=${PORT:-33898}
W=$(mktemp -d /tmp/rt-test-server.XXXXXX)
# Gone at the end, a failed build's too (the server's trap below replaces this one).
trap '[ -n "${KEEP:-}" ] || rm -rf "$W"' EXIT

fail() { echo "FAIL: $*"; exit 1; }
pass() { echo "PASS: $*"; }
for tool in cmake ninja openssl python3; do
    command -v "$tool" > /dev/null || fail "$tool is missing (scripts/setup-wsl.sh installs the rest)"
done

# One build at a time: two runs that find no server both run cmake and ninja into the
# same tree otherwise, and spoil each other's build. The check comes again once the lock
# is held, since the run that held it may have built it. Held through rt-server's build
# too (its key reads the libraries, which mustn't be half linked), let go before a server
# starts.
mkdir -p "$(dirname "$BUILD")"
exec 7> "$BUILD.lock"
if ! flock -n 7; then
    echo "Waiting for another run's build of the test server..."
    flock -w 1800 7 || fail "another run held $BUILD.lock for 30 minutes"
fi
if [ ! -x "$SAMPLE" ]; then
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
    # The revision it was built from, for rt-server (below): FreeRDP's own version.h says
    # "n/a" when the checkout's .git is a file (a submodule as CI and clones make it).
    git -C "$SRC" rev-parse HEAD > "$BUILD/rustytsc-freerdp-rev" 2> /dev/null || rm -f "$BUILD/rustytsc-freerdp-rev"
fi
# The revision the tree was built from: version.h's, else the one the build above wrote
# down. Another one than this checkout's FreeRDP: what the server does then says nothing
# about it (a fix missing, a log line of before), so nothing runs from it. (A checkout
# that can't tell its revision is let through.)
REV=$(sed -n 's/^#define FREERDP_GIT_REVISION "\(.*\)"$/\1/p' "$BUILD/include/freerdp/version.h" 2> /dev/null || true)
[[ "$REV" =~ ^[0-9a-f]{7,40}$ ]] || REV=$(cat "$BUILD/rustytsc-freerdp-rev" 2> /dev/null || true)
HERE=
[ -f "$SRC/CMakeLists.txt" ] && HERE=$(git -C "$SRC" rev-parse HEAD 2> /dev/null || true)
if [[ "$REV" =~ ^[0-9a-f]{7,40}$ && "$HERE" =~ ^[0-9a-f]{40}$ && "$HERE" != "$REV"* ]]; then
    fail "the test server was built from FreeRDP $REV, and this checkout has $HERE: rm -rf $BUILD to build it again"
fi
# The Sample opens its listener with no address, which binds every interface: anyone on
# the network could reach a server that takes any account. What runs is a copy that binds
# 127.0.0.1 only: the Sample's own sources, copied from those ninja built it from, with
# that one call changed, then compiled and linked by the commands ninja has for the
# original (the same flags and libraries). FreeRDP's sources and its own build of the
# Sample stay as they are. Seconds; again only when the Sample is built again.
if [ ! -x "$SERVER" ] || [ "$SAMPLE" -nt "$SERVER" ]; then
    echo "Building the test server's copy that listens on 127.0.0.1 only..."
    OBJ=server/Sample/CMakeFiles/sfreerdp-server.dir/
    CMDS=$(ninja -C "$BUILD" -t commands sfreerdp-server | grep -F "$OBJ") || fail "no build commands for the Sample in $BUILD"
    SDIR=$(sed -n 's#.* -c \(/[^ ]*\)/sfreerdp\.c$#\1#p' <<< "$CMDS")
    [ -n "$SDIR" ] && [ -f "$SDIR/sfreerdp.c" ] \
        || fail "the sources $BUILD was built from ('$SDIR') are gone: rm -rf $BUILD to build it again"
    LOOP=$BUILD/rustytsc-loopback
    rm -rf "$LOOP/obj" "$LOOP"/*.[ch]
    mkdir -p "$LOOP/obj"
    cp "$SDIR"/*.c "$SDIR"/*.h "$LOOP/"
    sed -i 's/instance->Open(instance, nullptr, /instance->Open(instance, "127.0.0.1", /' "$LOOP/sfreerdp.c"
    grep -qF 'instance->Open(instance, "127.0.0.1", ' "$LOOP/sfreerdp.c" \
        || fail "the Sample's sfreerdp.c no longer opens its listener as expected: change the patch above"
    while IFS= read -r c; do
        c=${c//"$OBJ"/rustytsc-loopback/obj/}
        c=${c//"$SDIR/"/"$LOOP/"}
        c=${c//"-o server/Sample/sfreerdp-server "/"-o rustytsc-loopback/sfreerdp-server.$$ "}
        (cd "$BUILD" && sh -c "$c") >> "$W/loopback.log" 2>&1 \
            || { tail -30 "$W/loopback.log"; rm -f "$SERVER.$$"; fail "building the test server's copy"; }
    done <<< "$CMDS"
    [ -x "$SERVER.$$" ] || fail "no link command for the Sample in $BUILD"
    # Moved into place whole: another run may be starting the one there.
    mv -f "$SERVER.$$" "$SERVER"
fi
# rt-server: its C files (tests/testserver) against this tree's libraries and the headers
# of the FreeRDP they were built from, into a folder of its own (the tree stays as it is:
# a Sample may be running from it). The binary is named after what it is built from (the
# sources, the libraries it links and their revision, the command), so another worktree's
# rt-server, or this tree rebuilt against another FreeRDP, gets a build of its own:
# seconds. The last line says which: "built: PATH".
if [ "${1:-}" = --build-rt-server ]; then
    RT_DIR=$HOME/.cache/rustytsc/rt-server
    RT_SRCS=("$ROOT"/tests/testserver/*.c)
    # rt-server reads and writes FreeRDP's structures (the peer, its context and update)
    # directly, so headers of another FreeRDP than the libraries' would compile and then
    # misbehave. The tree says which revision it was built from; the headers come from the
    # checkout it was configured from, else this worktree's, whichever is at that revision.
    # Neither: no build. (Not covered: headers changed in a checkout at that revision.)
    [[ "$REV" =~ ^[0-9a-f]{7,40}$ ]] \
        || fail "can't tell which FreeRDP $BUILD was built from ('$REV'): rm -rf $BUILD to build it again"
    FSRC=
    tried=
    for f in "$(sed -n 's/^CMAKE_HOME_DIRECTORY:INTERNAL=//p' "$BUILD/CMakeCache.txt")" "$SRC"; do
        [ -f "$f/include/freerdp/freerdp.h" ] || continue
        head=$(git -C "$f" rev-parse HEAD 2> /dev/null) || head=unknown
        [[ "$head" == "$REV"* ]] && { FSRC=$f; break; }
        tried+=" $f (at $head)"
    done
    [ -n "$FSRC" ] || fail "the test server's libraries are FreeRDP $REV, but no FreeRDP headers at that revision:${tried:- none found (git submodule update --init)}. rm -rf $BUILD to build it again from $SRC"
    # The server's channels (cliprdr, rdpsnd, disp, rdpdr, ...) are in libfreerdp-server3.
    RT_ARGS=(-std=gnu11 -O1 -g -Wall -Wextra -Wno-deprecated-declarations "${RT_SRCS[@]}"
        -I"$ROOT/tests/testserver" -I"$FSRC/include" -I"$FSRC/winpr/include" -I"$BUILD/include"
        -I"$BUILD/winpr/include" -L"$BUILD/server/common" -L"$BUILD/libfreerdp" -L"$BUILD/winpr/libwinpr"
        -Wl,-rpath,"$BUILD/server/common:$BUILD/libfreerdp:$BUILD/winpr/libwinpr"
        -lfreerdp-server3 -lfreerdp3 -lwinpr3 -lm)
    # rt-gfx.c's H.264 (AVC420) through libavcodec's libx264, where pkg-config finds it;
    # without it rt-server says so ("H.264: none: rt-server built without libavcodec").
    if pkg-config --exists libavcodec libavutil 2> /dev/null; then
        RT_ARGS+=(-DRT_WITH_AVCODEC $(pkg-config --cflags --libs libavcodec libavutil))
    fi
    KEY=$( { cat "${RT_SRCS[@]}" "$ROOT"/tests/testserver/*.h | sha256sum
             stat -L -c '%d %i %s %Y %n' "$BUILD/libfreerdp/libfreerdp3.so" "$BUILD/winpr/libwinpr/libwinpr3.so" \
                 "$BUILD/server/common/libfreerdp-server3.so"
             echo "$REV"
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
    else
        # Used again: its date is its last use, so that the prune above means "unused for
        # a week", not "built a week ago" (a worktree whose sources haven't changed).
        touch "$RT_OUT"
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
# Built: the lock is let go before the server starts (it runs for the whole check).
exec 7>&-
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
