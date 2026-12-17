#!/usr/bin/env bash
# Smoke test for shortcut capture in the app's windows and tabs (keyboardhook:i:1),
# for desktops that can't do it themselves (WSLg has no shortcuts-inhibit protocol).
#
# Usage: scripts/shortcut-smoke.sh HOST [--keep]
#
# Runs a headless sway (it has zwp_keyboard_shortcuts_inhibit_manager_v1) with Alt+Tab
# and Super bound to touch marker files, starts the debug rustytsc in it on HOST
# (windowed 1280x800, keyboardhook 1; credentials from the keyring, the certificate
# already accepted), and types through a virtual keyboard (tests/smoke/vk.c), clicking
# through a virtual pointer (tests/smoke/vp.c):
#   1. the app's window, its desktop focused: the keys reach the session, sway's
#      bindings don't fire;
#   2. ☰ › Move to Tab, a click in the tab's desktop: the same;
#   3. a click on the tab bar's Statistics button while the keyboard is there: the app
#      gives the shortcuts back at once, and the keys stay local (sway's bindings fire).
# The remote gets Alt+Tab, the Windows key and Esc. Clicks are at fixed points of the
# 1600x1000 output, so a change in the header or tab bar layout needs them updated
# (--keep leaves everything running; take a picture with grim to look). Interrupted, or
# past 5 minutes, it stops the session, the app and sway itself.
# Needs sway, grim (only for looking), gcc and wayland-scanner. Logs in /tmp/rt-sway.
set -u
HOST=${1:?usage: scripts/shortcut-smoke.sh HOST [--keep]}
KEEP=${2:-}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=/tmp/rt-sway
FAILED=0

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }

# The helpers.
build() {
    local xml
    xml=$(ls -d "$HOME"/.cargo/registry/src/*/wayland-protocols-wlr-*/wlr-protocols/unstable/wlr-virtual-pointer-unstable-v1.xml 2>/dev/null | head -1)
    [ -n "$xml" ] || { echo "no wlr-virtual-pointer-unstable-v1.xml in the cargo registry (build the workspace first)"; exit 2; }
    cd "$W" || exit 2
    wayland-scanner client-header "$ROOT/tests/smoke/virtual-keyboard-unstable-v1.xml" vk-client.h
    wayland-scanner private-code "$ROOT/tests/smoke/virtual-keyboard-unstable-v1.xml" vk-protocol.c
    wayland-scanner client-header "$xml" vp-client.h
    wayland-scanner private-code "$xml" vp-protocol.c
    gcc -O1 -I. -o vk "$ROOT/tests/smoke/vk.c" vk-protocol.c $(pkg-config --cflags --libs wayland-client) || exit 2
    gcc -O1 -I. -o vp "$ROOT/tests/smoke/vp.c" vp-protocol.c $(pkg-config --cflags --libs wayland-client) || exit 2
    cd - >/dev/null || exit 2
}

stop() {
    pkill -TERM -f "$BIN/rustytsc-session /v:$HOST" 2>/dev/null && sleep 3
    pkill -TERM -f "$BIN/rustytsc --new-instance --session-output=inherit /v:$HOST" 2>/dev/null && sleep 1
    pkill -f "sway -d -c $W/sway.cfg" 2>/dev/null
}

# Interrupted or out of time: nothing left running (the session disconnects first).
trap 'echo "interrupted: stopping the session, the app and sway"; stop; exit 130' INT TERM
( sleep 300; echo "FAIL: over 5 minutes, stopping"; kill -TERM $$ ) &
WATCHDOG=$!

pkill -f "sway -d -c $W/sway.cfg" 2>/dev/null; sleep 0.5
rm -rf "$W"; mkdir -p "$W"
build

cat > "$W/sway.cfg" <<CFG
output HEADLESS-1 resolution 1600x1000
default_border none
bindsym Mod1+Tab exec touch $W/alttab
bindsym --release Super_L exec touch $W/super
CFG
(
    unset WAYLAND_DISPLAY DISPLAY
    export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman
    setsid nohup sway -d -c "$W/sway.cfg" > "$W/sway.log" 2>&1 < /dev/null &
)
for _ in $(seq 50); do grep -q "Running compositor on wayland display" "$W/sway.log" && break; sleep 0.2; done
WAYLAND_DISPLAY=$(grep -o "Running compositor on wayland display '[^']*'" "$W/sway.log" | grep -o "wayland-[0-9]*")
[ -n "$WAYLAND_DISPLAY" ] || { echo "sway didn't start (see $W/sway.log)"; exit 2; }
export WAYLAND_DISPLAY
unset DISPLAY

# WAYLAND_DEBUG shows the inhibitor's requests and events in the app's log.
GDK_BACKEND=wayland WAYLAND_DEBUG=1 setsid nohup "$BIN/rustytsc" --new-instance --session-output=inherit "/v:$HOST" /w:1280 /h:800 --set=keyboardhook:i:1 --debug=host > "$W/app.log" 2>&1 < /dev/null &
for _ in $(seq 120); do grep -aq "session 1: connected\|session 1: exited" "$W/app.log" && break; sleep 0.5; done
grep -aq "session 1: connected" "$W/app.log" || { echo "the session didn't connect (see $W/app.log)"; stop; exit 2; }
sleep 3

click() { timeout 20 "$W/vp" 1600 1000 "$1" "$2"; sleep 1; }
keys_count() { grep -ac "host: Key" "$W/app.log"; }

# Alt+Tab and the Windows key (a modifier event first: wlroots switches to a new virtual
# keyboard on its first event, and sends keys held then in `enter`, not as presses);
# Esc closes the remote's Start menu. `$1`: seconds to wait before typing.
type_keys() {
    timeout 30 "$W/vk" m0 "s$(( ${1:-0} * 1000 + 300 ))" +56 m8 +15 -15 -56 m0 s300 +125 -125 s300 +1 -1 s500
}

# Expect the keys at the remote (`remote`) or at sway (`local`).
check() {
    local want=$1 what=$2 got=$3 fired
    sleep 1
    fired=$(ls "$W" | grep -E '^(alttab|super)$' | tr '\n' ' ')
    if [ "$want" = remote ] && [ "$got" -ge 4 ] && [ -z "$fired" ]; then
        pass "$what: the session got $got keys, sway's bindings didn't fire"
    elif [ "$want" = local ] && [ "$got" -eq 0 ] && [ "$fired" = "alttab super " ]; then
        pass "$what: sway's bindings fired ($fired), the session got no keys"
    else
        fail "$what: expected $want; the session got $got keys, sway's bindings fired: '${fired}'"
    fi
    rm -f "$W/alttab" "$W/super"
}

# 1. The app's window.
grep -aq "tab: shortcuts asked for the remote computer" "$W/app.log" && grep -aqE "zwp_keyboard_shortcuts_inhibitor_v1@[0-9]+\.active\(\)" "$W/app.log" \
    && pass "the window asked for the shortcuts and the compositor gave them" \
    || fail "no shortcut hold in the window"
n=$(keys_count); click 800 500; type_keys; check remote "window, desktop focused" $(( $(keys_count) - n ))

# 2. ☰ › Move to Tab, then a click in the tab's desktop.
click 1458 22; click 1390 74; sleep 2
n=$(keys_count); click 1000 600; type_keys; check remote "tab, desktop focused" $(( $(keys_count) - n ))

# 3. Focus to the tab bar's Statistics button while the keyboard is there.
click 1000 600
n=$(keys_count); l=$(wc -l < "$W/app.log")
type_keys 3 &
typing=$!
sleep 1.5
click 1536 68
# Only the typing: a bare `wait` would also wait for the app started above.
wait "$typing"
tail -n +"$l" "$W/app.log" | grep -aq "tab: shortcuts given back" \
    && pass "focus leaving the desktop gave the shortcuts back" \
    || fail "focus left the desktop but the shortcuts weren't given back"
check local "tab, Statistics button focused" $(( $(keys_count) - n ))
click 1536 68  # the statistics off again

if [ "$KEEP" = --keep ]; then
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY, logs in $W"
else
    stop
fi
kill "$WATCHDOG" 2>/dev/null
[ $FAILED = 0 ] && echo "all passed" || echo "some failed (logs in $W)"
exit $FAILED
