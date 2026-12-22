#!/usr/bin/env bash
# Smoke test for shortcut capture in the app's windows and tabs (keyboardhook:i:1),
# for desktops that can't do it themselves (WSLg has no shortcuts-inhibit protocol).
#
# Usage: scripts/shortcut-smoke.sh [HOST] [--keep]
#
# Runs a headless sway (it has zwp_keyboard_shortcuts_inhibit_manager_v1) with Alt+Tab
# and Super bound to touch marker files, starts the debug rustytsc in it on HOST
# (windowed 1280x800, keyboardhook 1; credentials from the keyring, the certificate
# already accepted), or without HOST on FreeRDP's Sample server on this machine
# (tests/smoke/sample-server.sh: its certificate in a throwaway store, the account on a
# pipe), and types through a virtual keyboard (tests/smoke/vk.c), clicking through a
# virtual pointer (tests/smoke/vp.c). The app's window and tab (live case U19):
#   1. the app's window, its desktop focused: the keys reach the session, sway's
#      bindings don't fire;
#   2. ☰ › Move to Tab, a click in the tab's desktop: the same;
#   3. a click on the tab bar's Statistics button while the keyboard is there: the app
#      gives the shortcuts back at once, and the keys stay local (sway's bindings fire).
# On the Sample server, rustytsc-session on its own then (live cases E4 and E5):
#   4. full screen, keyboardhook 0: no hold; the keys stay local;
#   5. full screen, keyboardhook 2: the keys reach the session; Ctrl+Alt+Enter leaves
#      full screen for a window, which gives the shortcuts back (the keys stay local);
#   6. a window, keyboardhook 1: the keys reach the session.
# The remote gets Alt+Tab, the Windows key and Esc. Clicks are at fixed points of the
# 1600x1000 output, so a change in the header or tab bar layout needs them updated
# (--keep leaves everything running, on the test server the headless environment too,
# until Ctrl+C; take a picture with grim to look). Interrupted, hung up, past 5 minutes
# or ended early by an error, it stops the session, the app and sway itself.
# Needs sway, grim (only for looking), gcc and wayland-scanner (tests/smoke/headless-sway.sh).
# Logs in /tmp/rt-sway (SMOKE_DIR).
set -u
HOST=
case ${1:-} in --keep | "") ;; *) HOST=$1; shift ;; esac
KEEP=${1:-}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# On the test server, inside the headless environment (its own bus and keyring: the app's
# manager opens the run's connections directory, never yours).
if [ -z "$HOST" ] && [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "$KEEP" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-sway}
FAILED=0

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }

source "$ROOT/tests/smoke/headless-sway.sh"
SAMPLE_PORT=${SAMPLE_PORT:-33904}
source "$ROOT/tests/smoke/sample-server.sh"

# Only this run's sessions and app (see smoke_kill), the server and sway. Once: a
# signal's trap runs it, then the exit's.
stop() {
    # Once, and whole: a signal (a second Ctrl+C, the watchdog) can't cut it short, and
    # the watchdog goes first, so it can't report a stop that a normal end is making.
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_kill TERM "^$BIN/rustytsc-session " && sleep 3
    smoke_kill TERM "^$BIN/rustytsc --new-instance --session-output=inherit /v:" && sleep 1
    smoke_stop_server
    smoke_stop_sway
}

# Interrupted, hung up or out of time: nothing left running (the session disconnects
# first).
trap 'echo "interrupted: stopping the session, the app and sway"; stop; exit 130' INT TERM HUP
# Any other end too (an error under set -u, an early exit): nothing outlives the run.
trap stop EXIT

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
smoke_build_helpers || exit 2
[ -n "$HOST" ] || smoke_build_server || exit 2
smoke_start_sway <<CFG || { stop; exit 2; }
bindsym Mod1+Tab exec touch $W/alttab
bindsym --release Super_L exec touch $W/super
CFG
smoke_watchdog 300
CREDS=()
ACCOUNT=/dev/null
if [ -z "$HOST" ]; then
    smoke_start_server || { stop; exit 2; }
    HOST=$SAMPLE_HOST
    export XDG_CONFIG_HOME=$W/config XDG_DATA_HOME=$W/data
    smoke_trust_server "$XDG_CONFIG_HOME"
    printf '%s\n%s\n' "$SAMPLE_USER" "$SAMPLE_PASSWORD" > "$W/account"
    ACCOUNT=$W/account
    CREDS=(--credentials-fd=3)
fi

# WAYLAND_DEBUG shows the inhibitor's requests and events in the app's log.
GDK_BACKEND=wayland WAYLAND_DEBUG=1 setsid nohup "$BIN/rustytsc" --new-instance --session-output=inherit "/v:$HOST" /w:1280 /h:800 --set=keyboardhook:i:1 --debug=host "${CREDS[@]}" \
    > "$W/app.log" 2>&1 < /dev/null 3< <(cat "$ACCOUNT") &
for _ in $(seq 120); do grep -aq "session 1: connected\|session 1: exited" "$W/app.log" && break; sleep 0.5; done
grep -aq "session 1: connected" "$W/app.log" || { echo "the session didn't connect (see $W/app.log)"; stop; exit 2; }
sleep 3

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
click "$STATS_X" "$BAR_Y"
# Only the typing: a bare `wait` would also wait for the app started above.
wait "$typing"
tail -n +"$l" "$W/app.log" | grep -aq "tab: shortcuts given back" \
    && pass "focus leaving the desktop gave the shortcuts back" \
    || fail "focus left the desktop but the shortcuts weren't given back"
check local "tab, Statistics button focused" $(( $(keys_count) - n ))
click "$STATS_X" "$BAR_Y"  # the statistics off again

# 4. to 6. The session on its own, on the Sample server.
if [ -n "${SAMPLE_PID:-}" ]; then
    smoke_kill TERM "^$BIN/rustytsc --new-instance --session-output=inherit /v:"
    for _ in $(seq 25); do [ -z "$(smoke_mine "^$BIN/rustytsc(-session)? ")" ] && break; sleep 0.2; done
    # session NAME LINE...: rustytsc-session on a file with those lines, signed in.
    session() {
        local name=$1
        shift
        smoke_rdp "$W/$name.rdp" "$@"
        WAYLAND_DEBUG=client setsid "$BIN/rustytsc-session" "$W/$name.rdp" --connect-untrusted --cert-fingerprint="$SAMPLE_FP" \
            --credentials-fd=3 3< <(cat "$ACCOUNT") > "$W/$name.log" 2>&1 < /dev/null &
        S=$!
        SLOG=$W/$name.log
        smoke_wait "$SLOG" "signed in to the remote computer" 60 || { fail "$name: no sign-in (see $SLOG)"; end_session; return 1; }
        sleep 2
    }
    # fullscreen: the session's window's fullscreen_mode (0 or 1).
    fullscreen() {
        swaymsg -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("pid") == int(sys.argv[1]):
        print(n.get("fullscreen_mode", 0)); sys.exit()
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))' "$S"
    }
    # presses CODE FROM: the session saw that key pressed after line FROM of its log.
    presses() { tail -n +"$2" "$SLOG" | grep -acE "wl_keyboard[@#][0-9]+\.key\([0-9]+, [0-9]+, $1, 1\)"; }
    # session_check WANT WHAT FROM: the keys at the session (remote) or at sway (local).
    session_check() {
        local tab super fired
        sleep 1
        tab=$(presses 15 "$3"); super=$(presses 125 "$3")
        fired=$(ls "$W" | grep -E '^(alttab|super)$' | tr '\n' ' ')
        if [ "$1" = remote ] && [ "$tab" -ge 1 ] && [ "$super" -ge 1 ] && [ -z "$fired" ]; then
            pass "$2: the session got Tab and Super, sway's bindings didn't fire"
        elif [ "$1" = local ] && [ "$tab" = 0 ] && [ "$fired" = "alttab super " ]; then
            pass "$2: sway's bindings fired ($fired), the session got no Tab"
        else
            fail "$2: expected $1; the session got $tab Tab and $super Super presses, sway's bindings fired: '$fired'"
        fi
        rm -f "$W/alttab" "$W/super"
    }
    # end_session: closed as its window's button does; stopped if it doesn't end, so the
    # next case's clicks and keys can't reach it.
    end_session() {
        swaymsg "[pid=$S] kill" > /dev/null 2>&1
        for _ in $(seq 50); do kill -0 "$S" 2> /dev/null || return 0; sleep 0.2; done
        fail "$(basename "$SLOG" .log): still running 10 s after closing its window"
        kill -TERM "$S" 2> /dev/null; sleep 2; kill -KILL "$S" 2> /dev/null
    }

    if session e4 "screen mode id:i:2" "displayconnectionbar:i:0" "keyboardhook:i:0"; then
        [ "$(fullscreen)" = 1 ] && pass "E4: full screen" || fail "E4: not in full screen"
        l=$(wc -l < "$SLOG"); type_keys; session_check local "E4: keyboardhook 0" "$l"
        grep -aq "shortcuts go to the remote computer" "$SLOG" && fail "E4: it held the shortcuts" || pass "E4: no hold"
        end_session
    fi
    if session e5 "screen mode id:i:2" "displayconnectionbar:i:1" "pinconnectionbar:i:0" "keyboardhook:i:2"; then
        click 800 600
        l=$(wc -l < "$SLOG"); type_keys; session_check remote "E5: full screen, keyboardhook 2" "$l"
        # The hold comes with the keyboard's focus: here, once the virtual keyboard is there.
        grep -aq "shortcuts go to the remote computer" "$SLOG" && grep -aqE "zwp_keyboard_shortcuts_inhibitor_v1[@#][0-9]+\.active\(\)" "$SLOG" \
            && pass "E5: full screen holds the shortcuts, the compositor gave them" || fail "E5: no hold"
        l=$(wc -l < "$SLOG")
        timeout 10 "$W/vk" m0 s300 m12 +28 -28 m0 s300
        for _ in $(seq 25); do [ "$(fullscreen)" = 0 ] && break; sleep 0.2; done
        [ "$(fullscreen)" = 0 ] && tail -n +"$l" "$SLOG" | grep -aqE "zwp_keyboard_shortcuts_inhibitor_v1[@#][0-9]+\.destroy\(\)" \
            && pass "E5: Ctrl+Alt+Enter leaves full screen and gives the shortcuts back" || fail "E5: Ctrl+Alt+Enter: fullscreen_mode $(fullscreen)"
        sleep 1
        l=$(wc -l < "$SLOG"); type_keys; session_check local "E5: in a window, keyboardhook 2" "$l"
        end_session
    fi
    if session e5b "screen mode id:i:1" "keyboardhook:i:1" "desktopwidth:i:1280" "desktopheight:i:800"; then
        click 800 500
        l=$(wc -l < "$SLOG"); type_keys; session_check remote "E5: a window, keyboardhook 1" "$l"
        grep -aq "shortcuts go to the remote computer" "$SLOG" && pass "E5: a window holds them with keyboardhook 1" || fail "E5: no hold in a window"
        end_session
    fi
fi

if [ "$KEEP" = --keep ]; then
    # Left running on purpose: not stopped at the exit.
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY, logs in $W"
else
    stop
fi
kill "$WATCHDOG" 2>/dev/null
[ $FAILED = 0 ] && echo "all passed" || echo "some failed (logs in $W)"
exit $FAILED
