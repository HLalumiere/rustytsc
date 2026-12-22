#!/usr/bin/env bash
# Smoke test for the app's preferences (app.toml, ☰ › Preferences…), without a remote
# computer: what plain rustytsc opens, where a connection from a file shows, and
# minimizing to the notification area.
#
# Usage: scripts/prefs-smoke.sh [--keep]
#
# Runs inside tests/smoke/headless-env.sh (a private D-Bus session bus whose services get
# the run's throwaway folders, a throwaway keyring), with a headless sway
# (tests/smoke/headless-sway.sh), a stand-in notification area
# (tests/smoke/fake-sni-watcher.py), a throwaway config folder, and the debug rustytsc
# with the fake session (crates/launcher/examples/fakesession.rs). Each start is a new
# rustytsc with an app.toml written first:
#   1. start = manager, minimize_to_tray: plain rustytsc opens the manager alone;
#   2. its minimize button hides it, and its icon (the app's pixels) is in the
#      notification area;
#   3. clicking the icon brings the manager back, and the icon goes; hidden again, it
#      comes back when the notification area goes away;
#   4. ☰ › Preferences…, its notification-area switch off: app.toml says so, and the
#      minimize button then leaves the manager where it was (no icon);
#   5. files_open = tab: rustytsc FILE opens the manager with the connection in a tab;
#   6. files_open = window: rustytsc FILE opens the connection in a window, no manager;
#   7. start = dialog: plain rustytsc opens the connection dialog;
#   8. the dialog minimized to the notification area stays there when a session ends
#      and when the manager closes (the single rustytsc, on the run's own bus), and
#      its icon brings it back.
# Pictures of the menu and the preferences go to /tmp/rt-prefs (SMOKE_DIR). Clicks are at
# fixed points of the 1600x1000 output. Past 4 minutes, interrupted, hung up or ended
# early by an error, it stops everything; --keep leaves the app, the stand-in and sway
# running (the headless environment with them, until Ctrl+C) when it ends normally.
# Build first: scripts/cargo.sh build -p rustytsc --bins --examples.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-prefs}
FAILED=0
WATCH=
source "$ROOT/tests/smoke/headless-sway.sh"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }

for f in "$BIN/rustytsc" "$BIN/examples/fakesession"; do
    [ -x "$f" ] || { echo "$f is missing: scripts/cargo.sh build -p rustytsc --bins --examples"; exit 2; }
done

# Only this run's app and fake sessions (see smoke_kill).
stop_app() {
    smoke_term "^$BIN/rustytsc "
    smoke_kill TERM "^$BIN/examples/fakesession"
}
# Once: a signal's trap runs it, then the exit's.
stop() {
    # Once, and whole: a signal (a second Ctrl+C, the watchdog) can't cut it short, and
    # the watchdog goes first, so it can't report a stop that a normal end is making.
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    stop_app
    [ -n "$WATCH" ] && kill "$WATCH" 2>/dev/null
    smoke_stop_sway
}

trap 'echo "interrupted: stopping the app and sway"; stop; exit 130' INT TERM HUP
# Any other end too (an error under set -u, an early exit): nothing outlives the run.
trap stop EXIT
smoke_watchdog 240

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; stop; exit 2; }
mkdir -p "$W/config/rustytsc" "$W/data"
smoke_build_helpers || { stop; exit 2; }
printf 'full address:s:alpha.invalid\r\nscreen mode id:i:1\r\n' > "$W/Alpha.rdp"
export XDG_DATA_HOME=$W/data XDG_CONFIG_HOME=$W/config
# start_watcher: the stand-in notification area, its lines added to watcher.log.
start_watcher() {
    local ready
    ready=$(grep -c "watcher ready" "$W/watcher.log" 2>/dev/null)
    python3 "$ROOT/tests/smoke/fake-sni-watcher.py" >> "$W/watcher.log" 2>&1 &
    WATCH=$!
    for _ in $(seq 20); do [ "$(grep -c "watcher ready" "$W/watcher.log")" -gt "${ready:-0}" ] && break; sleep 0.2; done
}
start_watcher
smoke_start_sway < /dev/null || { stop; exit 2; }

MANAGER="rustytsc - Connection Manager"
# The manager's minimize and ☰ buttons, its menu's Preferences…, and the preferences'
# notification-area switch (the manager filling the output).
MIN_X=1502; MENU_X=1462; BAR_Y=22
PREFS_Y=298; PREFS_X=1426
TRAY_SWITCH_X=1028; TRAY_SWITCH_Y=574

# run APP_TOML [ARGS...]: a new rustytsc with that app.toml.
run() {
    stop_app
    printf '%b' "$1" > "$W/config/rustytsc/app.toml"
    shift
    GDK_BACKEND=wayland setsid nohup "$BIN/rustytsc" --new-instance --session-output=inherit --session-binary="$BIN/examples/fakesession" "$@" > "$W/app.log" 2>&1 < /dev/null &
    started "$@"
}
windows() { smoke_windows | tr '\n' ';'; }
# started [FILE]: the app is up: its first window, a file's connection where one was
# given, then a second for whatever else would come (the checks want those windows only).
# Half a minute at most for the window: the first start on a cold machine takes seconds.
started() {
    local i
    for i in $(seq 300); do [ -n "$(windows)" ] && break; sleep 0.1; done
    [ $# = 0 ] || for i in $(seq 50); do grep -aq "^fake .*: connected" "$W/app.log" && break; sleep 0.1; done
    sleep 1
}

# 1. to 4. The manager first, and the notification area.
run 'start = "manager"\nminimize_to_tray = true\n'
[ "$(windows)" = "$MANAGER;" ] && pass "start = manager: plain rustytsc opens the manager alone" || fail "start = manager: windows [$(windows)]"
click "$MIN_X" "$BAR_Y"
# Registered by its connection's unique name, as in the Flatpak (no well-known name).
NAME=$(grep -o '^registered :[0-9.]*' "$W/watcher.log" | head -1 | cut -d' ' -f2)
if [ -z "$(windows)" ] && [ -n "$NAME" ]; then pass "minimize hides the manager, its icon is in the notification area"; else fail "minimize: windows [$(windows)], icon [$NAME]"; fi
pixmap=$(gdbus call --session --dest "$NAME" --object-path /StatusNotifierItem --method org.freedesktop.DBus.Properties.Get org.kde.StatusNotifierItem IconPixmap 2>&1)
case "$pixmap" in "(<[(64, 64, [byte "*) pass "the icon has the app's 64x64 pixels" ;; *) fail "the icon's pixels: ${pixmap:0:80}" ;; esac
gdbus call --session --dest "$NAME" --object-path /StatusNotifierItem --method org.kde.StatusNotifierItem.Activate 0 0 > /dev/null
sleep 1.5
if [ "$(windows)" = "$MANAGER;" ] && grep -q "^gone $NAME" "$W/watcher.log"; then pass "clicking the icon brings the manager back, and the icon goes"; else fail "the icon clicked: windows [$(windows)], watcher [$(tr '\n' ';' < "$W/watcher.log")]"; fi
click "$MIN_X" "$BAR_Y"
hidden=$(windows)
kill "$WATCH"; sleep 1.5
if [ -z "$hidden" ] && [ "$(windows)" = "$MANAGER;" ]; then pass "the notification area gone, the hidden manager comes back"; else fail "the notification area gone: windows hidden [$hidden], now [$(windows)]"; fi
start_watcher
click "$MENU_X" "$BAR_Y"; grim -s 0.5 "$W/menu.png"
click "$PREFS_X" "$PREFS_Y"; sleep 0.5; grim -s 0.5 "$W/preferences.png"
click "$TRAY_SWITCH_X" "$TRAY_SWITCH_Y"
grep -q "^minimize_to_tray = false" "$W/config/rustytsc/app.toml" && pass "the preferences' switch writes app.toml" || fail "the preferences' switch: app.toml is [$(grep -v '^#' "$W/config/rustytsc/app.toml" | tr '\n' ';')]"
timeout 10 "$W/vk" +1 -1 s300  # Escape closes the preferences
registered=$(grep -c "^registered" "$W/watcher.log")
click "$MIN_X" "$BAR_Y"
[ "$(windows)" = "$MANAGER;" ] && [ "$(grep -c "^registered" "$W/watcher.log")" = "$registered" ] && pass "switched off, minimize leaves the notification area alone" || fail "switched off: windows [$(windows)], icons registered $(grep -c "^registered" "$W/watcher.log")"

# 5. to 7. Where a file's connection shows; the dialog first.
run 'files_open = "tab"\n' "$W/Alpha.rdp"
if [ "$(windows)" = "$MANAGER;" ] && grep -aq "^fake alpha.invalid: connected" "$W/app.log"; then pass "files_open = tab: the file's connection is in a tab of the manager"; else fail "files_open = tab: windows [$(windows)]"; fi
run 'files_open = "window"\n' "$W/Alpha.rdp"
w=$(windows)
if [ -n "$w" ] && [[ "$w" != *"$MANAGER"* ]] && grep -aq "^fake alpha.invalid: connected" "$W/app.log"; then pass "files_open = window: the file's connection is in a window of its own ($w)"; else fail "files_open = window: windows [$w]"; fi
run 'start = "dialog"\n'
w=$(windows)
[ "$w" = "rustytsc - Remote Desktop Connection;" ] && pass "start = dialog: plain rustytsc opens the dialog" || fail "start = dialog: windows [$w]"

# 8. A dialog minimized to the notification area isn't tidied away (review finding #18):
# not when a session ends, nor when the manager closes. This one is the single rustytsc
# (no --new-instance; the bus is the run's own), so later starts hand over to it.
stop_app
printf '%b' 'start = "dialog"\nminimize_to_tray = true\nfiles_open = "window"\n' > "$W/config/rustytsc/app.toml"
GDK_BACKEND=wayland setsid nohup "$BIN/rustytsc" --session-output=inherit --session-binary="$BIN/examples/fakesession" > "$W/app.log" 2>&1 < /dev/null &
UNIQUE=$!
started
DIALOG="rustytsc - Remote Desktop Connection"
OBJ=/io/github/hlalumiere/rustytsc
path=
for n in $(seq 10); do
    acts=$(gdbus call --session --dest io.github.hlalumiere.rustytsc --object-path "$OBJ/window/$n" --method org.gtk.Actions.List 2> /dev/null)
    [[ "$acts" == *"'minimize-to-tray'"* && "$acts" == *"'save-as'"* ]] && { path=$OBJ/window/$n; break; }
done
if [ "$(windows)" != "$DIALOG;" ] || [ -z "$path" ]; then
    fail "the single rustytsc: windows [$(windows)], the dialog's actions at [$path]"
else
    registered=$(grep -c "^registered" "$W/watcher.log")
    # As the dialog's minimize button does.
    gdbus call --session --dest io.github.hlalumiere.rustytsc --object-path "$path" --method org.gtk.Actions.Activate minimize-to-tray '@av []' '@a{sv} {}' > /dev/null
    sleep 1.5
    NAME=$(grep -o '^registered :[0-9.]*' "$W/watcher.log" | tail -1 | cut -d' ' -f2)
    if [ -z "$(windows)" ] && [ "$(grep -c "^registered" "$W/watcher.log")" -gt "$registered" ] \
        && grep -aqF "tray: $DIALOG hidden in the notification area" "$W/app.log"; then
        pass "the dialog minimized to the notification area"
    else
        fail "the dialog minimized: windows [$(windows)], icon [$NAME]"
    fi
    alive() { kill -0 "$UNIQUE" 2> /dev/null && ! grep -aq "tray: icon gone" "$W/app.log" && ! grep -q "^gone $NAME" "$W/watcher.log"; }
    timeout 10 "$BIN/rustytsc" "$W/Alpha.rdp" < /dev/null > /dev/null 2>&1
    for _ in $(seq 25); do smoke_windows | grep -qx "alpha.invalid - rustytsc" && break; sleep 0.2; done
    swaymsg '[title="^alpha\.invalid - rustytsc$"] kill' > /dev/null
    for _ in $(seq 25); do grep -aq "session 1: exited" "$W/app.log" && break; sleep 0.2; done
    sleep 1.5
    if grep -aq "a later start handed over: connect with" "$W/app.log" && grep -aq "session 1: exited (status 0)" "$W/app.log" && alive && [ -z "$(windows)" ]; then
        pass "a session ending leaves the dialog in the notification area"
    else
        fail "after a session ended: app $(kill -0 "$UNIQUE" 2> /dev/null && echo alive || echo gone), windows [$(windows)]"
    fi
    timeout 10 "$BIN/rustytsc" --manager < /dev/null > /dev/null 2>&1
    for _ in $(seq 25); do [ "$(windows)" = "$MANAGER;" ] && break; sleep 0.2; done
    # The manager must have come, alone, before its close can mean anything.
    if [ "$(windows)" = "$MANAGER;" ] && grep -aq "a later start handed over: the connection manager" "$W/app.log"; then
        click "$((SWAY_W - 24))" 22; sleep 1.5
        if [ -z "$(windows)" ] && alive; then
            pass "the manager closing leaves it there too"
        else
            fail "after the manager closed: app $(kill -0 "$UNIQUE" 2> /dev/null && echo alive || echo gone), windows [$(windows)]"
        fi
    else
        fail "rustytsc --manager handed over no manager: windows [$(windows)]"
    fi
    gdbus call --session --dest "$NAME" --object-path /StatusNotifierItem --method org.kde.StatusNotifierItem.Activate 0 0 > /dev/null
    sleep 1.5
    if [ "$(windows)" = "$DIALOG;" ] && grep -aq "tray: icon gone" "$W/app.log"; then
        pass "its icon brings the dialog back"
    else
        fail "the icon clicked: windows [$(windows)]"
    fi
fi

kill "$WATCHDOG" 2>/dev/null
if [ "$KEEP" = --keep ]; then
    # Left running on purpose: not stopped at the exit. headless-env keeps its bus (which
    # the app and the stand-in need) until Ctrl+C, so this script needn't wait.
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY, logs in $W"
else
    stop
fi
[ $FAILED = 0 ] && echo "all passed (pictures: $W/menu.png, $W/preferences.png)" || echo "some failed (logs in $W)"
exit $FAILED
