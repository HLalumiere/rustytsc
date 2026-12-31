#!/usr/bin/env bash
# Smoke test for the manager's tabs with several connections at once, without a remote
# computer: the buttons at the end of the tab bar are one set for every tab, and act on
# the tab shown.
#
# Usage: scripts/tabs-smoke.sh [--keep]
#
# Runs a headless sway (tests/smoke/headless-sway.sh), a throwaway connections directory
# with three connections (Alpha, Bravo, Charlie, to *.invalid), and the debug rustytsc
# --manager with the fake session (crates/launcher/examples/fakesession.rs) in place of
# rustytsc-session: each fake draws a colour of its own and logs what the app sends it.
# Clicks through a virtual pointer (and keys through a virtual keyboard):
#   1. a double-click on each connection: three tabs, one set of buttons;
#   2. Statistics with Charlie shown: only Charlie's session is told (on);
#   3. Alpha's tab, Statistics: Alpha is told on (the button followed the tab: off);
#   4. Charlie's tab, Statistics: Charlie is told off (the button showed it on);
#   5. Bravo's tab, Send Ctrl+Alt+Del: only Bravo gets it;
#   6. Bravo's own ✕ on its tab: only Bravo disconnects, two tabs stay.
# Then closing the manager with tabs open asks first:
#   7. Cancel: the manager stays, its sessions aren't told anything;
#   8. Move to Windows: the manager goes, Alpha and Charlie go on in windows of their own;
#   9. Alpha's ☰ › Move to Tab: the manager comes back with Alpha's tab;
#  10. Disconnect: only Alpha disconnects, Charlie's window stays.
# Then a new manager, files opening in tabs:
#  11. a file's connection (no entry in the tree) in a tab, then Alpha's: closing
#      Alpha's leaves the file's shown, and Show in Active sessions brings it back;
#      Alt+1 and Alt+2 go to the first tab and the second.
# Then a manager without connections, whose sidebar has buttons with an underlined letter:
#  12. in a tab, Alt+F, Alt+N and Alt+I are the remote computer's, their releases too, and
#      press none of them; with the keyboard elsewhere in the window, Alt+N does.
# A picture of the chosen tab's ✕ and the buttons goes to /tmp/rt-tabs/toolbar.png (all
# in SMOKE_DIR, else /tmp/rt-tabs). Clicks are at fixed points of the 1600x1000 output: a
# change in the tree or tab bar layout needs them updated (--keep leaves everything
# running, the headless environment with it, until Ctrl+C; take a picture with grim to
# look). It runs itself inside tests/smoke/headless-env.sh: its own bus and throwaway
# keyring, so the directory's key never reaches yours. Interrupted, hung up, past 4
# minutes or ended early by an error, it stops the app and sway, and removes the
# throwaway directory's keyring entry (with --keep, only if it doesn't get to the end).
# Build first: scripts/cargo.sh build -p rustytsc --bins --examples.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-tabs}
FAILED=0
source "$ROOT/tests/smoke/headless-sway.sh"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }

for f in "$BIN/rustytsc" "$BIN/examples/fakesession" "$BIN/examples/forgetdir"; do
    [ -x "$f" ] || { echo "$f is missing: scripts/cargo.sh build -p rustytsc --bins --examples"; exit 2; }
done

# Only this run's app and fake sessions (see smoke_kill), and sway. Once: a signal's trap
# runs it, then the exit's.
stop() {
    # Once, and whole: a signal (a second Ctrl+C, the watchdog) can't cut it short, and
    # the watchdog goes first, so it can't report a stop that a normal end is making.
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "^$BIN/rustytsc "
    smoke_kill TERM "^$BIN/examples/fakesession"
    smoke_stop_sway
    [ -O "$W" ] && [ -d "$W/data" ] && "$BIN/examples/forgetdir" "$W/data" > /dev/null
}

trap 'echo "interrupted: stopping the app and sway"; stop; exit 130' INT TERM HUP
# Any other end too (an error under set -u, an early exit): nothing outlives the run.
trap stop EXIT
smoke_watchdog 240

# The last run's directory leaves the keyring, if that folder is ours.
[ -O "$W" ] && [ -d "$W/data" ] && "$BIN/examples/forgetdir" "$W/data" > /dev/null
rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; stop; exit 2; }
mkdir -p "$W/rdp" "$W/config"
smoke_build_helpers || { stop; exit 2; }
for n in Alpha Bravo Charlie; do
    printf 'full address:s:%s.invalid\r\nscreen mode id:i:1\r\n' "$(echo "$n" | tr A-Z a-z)" > "$W/rdp/$n.rdp"
done
export XDG_DATA_HOME=$W/data XDG_CONFIG_HOME=$W/config
timeout 20 "$BIN/rustytsc" --import="$W/rdp/Alpha.rdp" --import="$W/rdp/Bravo.rdp" --import="$W/rdp/Charlie.rdp" < /dev/null > "$W/import.log" 2>&1
grep -q "3 connections added" "$W/import.log" || { echo "the import failed (see $W/import.log)"; stop; exit 2; }
smoke_start_sway < /dev/null || { stop; exit 2; }
GDK_BACKEND=wayland setsid nohup "$BIN/rustytsc" --new-instance --session-output=inherit --session-binary="$BIN/examples/fakesession" --manager > "$W/app.log" 2>&1 < /dev/null &
# The manager's window (the first start on a cold machine took 8 s on CI's runner, where
# this waited a fixed 4), then a second for its rows to be laid out.
for _ in $(seq 300); do smoke_windows | grep -qxF "rustytsc - Connection Manager" && break; sleep 0.1; done
sleep 1

# The tree's rows and the tab bar's buttons (full-size output pixels).
ROW_Y=(114 152 190)
TAB_X=(492 830 1168)
# Bravo's own close button (a tab shows one when chosen), and the second of two tabs'.
BRAVO_CLOSE_X=982
ALPHA_CLOSE_X=1320
# Show on the first Active sessions row, in an entry's details.
SHOW_X=1390; SHOW_Y=114
# The question on closing the manager is answered by keyboard: libadwaita lays its
# buttons out side by side or stacked (1.9 stacks these three), so they have no fixed
# place: Alt and each one's underlined letter (C, M, D).
answer() {
    local key
    case $1 in cancel) key=46 ;; windows) key=50 ;; disconnect) key=32 ;; esac
    timeout 10 "$W/vk" +56 m8 s300 +"$key" -"$key" m0 -56 s300
    sleep 1
    grep -aq "manager: closing answered: $1" "$W/app.log" || fail "the question took no $1 (Alt+${2:-?})"
}
# A session window's ☰ and its first item (Move to Tab), from the window's left edge.
MENU_DX=662
MENU_Y=22
TO_TAB_DX=584
TO_TAB_Y=74

mark() { MARK=$(wc -l < "$W/app.log"); }
# What the fakes were told since the mark (not focus, clipboard, size, the pointer, or a
# tab's frames drawn: Drawn, with Suppress Output).
told() { tail -n +"$((MARK + 1))" "$W/app.log" | grep -a "^fake " | grep -avE ": (Focus|ClipOffer|Size|Key|Button|Axis|Drawn) "; }
# expect WHAT LINE...: the fakes were told exactly these lines since the mark.
expect() {
    local what=$1 got want
    shift
    sleep 0.5
    got=$(told)
    want=$(printf '%s\n' "$@")
    if [ "$got" = "$want" ]; then pass "$what"; else fail "$what: expected [$(echo "$want" | tr '\n' ';')] got [$(echo "$got" | tr '\n' ';')]"; fi
}

# 1. Three tabs.
for y in "${ROW_Y[@]}"; do click 100 "$y" 2; done
sleep 1
n=$(grep -ac "^fake .*: connected" "$W/app.log")
[ "$n" = 3 ] && pass "three connections in tabs" || fail "three connections in tabs: $n connected"

# 2. to 6. The buttons act on the tab shown.
mark; click "$STATS_X" "$BAR_Y"
expect "Statistics with Charlie shown goes to Charlie" "fake charlie.invalid: Stats(true)"
mark; click "${TAB_X[0]}" "$BAR_Y"; click "$STATS_X" "$BAR_Y"
expect "Statistics on Alpha's tab turns Alpha's on (the button followed the tab)" "fake alpha.invalid: Stats(true)"
mark; click "${TAB_X[2]}" "$BAR_Y"; click "$STATS_X" "$BAR_Y"
expect "Statistics on Charlie's tab turns Charlie's off (the button showed it on)" "fake charlie.invalid: Stats(false)"
mark; click "${TAB_X[1]}" "$BAR_Y"; click "$CAD_X" "$BAR_Y"
expect "Send Ctrl+Alt+Del on Bravo's tab goes to Bravo" "fake bravo.invalid: SendKeys(CtrlAltDel)"
grim -g "1280,50 320x36" -s 2 "$W/toolbar.png"
mark; click "$BRAVO_CLOSE_X" "$BAR_Y"
expect "Bravo's own ✕ disconnects Bravo only" "fake bravo.invalid: Disconnect" "fake bravo.invalid: ended"
# Anchored: the manager's own command line names the fake too (--session-binary=).
alive=$(smoke_mine "^$BIN/examples/fakesession" | wc -l)
[ "$alive" = 2 ] && pass "two sessions left (Alpha, Charlie)" || fail "two sessions left: $alive running"

# 7. to 10. Closing the manager with tabs open (as its close button does).
MANAGER="rustytsc - Connection Manager"
has_window() { smoke_windows | grep -qxF "$1"; }
# Its own close button, at the header bar's right end while it fills the output (sway's
# kill reaches GTK 4.22 only once: after Cancel, a second one was dropped).
close_manager() { click "$((SWAY_W - 24))" 22; sleep 0.5; }
mark; close_manager
grep -aq "manager: closing with 2 tab(s) open asks first" "$W/app.log" && pass "closing with two tabs asks" || fail "closing with two tabs asks: no question in the log"
answer cancel C
expect "Cancel tells the sessions nothing"
has_window "$MANAGER" && pass "Cancel keeps the manager" || fail "Cancel keeps the manager: it's gone"
mark; close_manager; answer windows M
expect "Move to Windows tells the sessions nothing"
if ! has_window "$MANAGER" && has_window "Alpha - rustytsc" && has_window "Charlie - rustytsc"; then
    pass "Move to Windows: the manager closed, Alpha and Charlie in windows"
else
    fail "Move to Windows: windows are [$(smoke_windows | tr '\n' ';')]"
fi
alive=$(smoke_mine "^$BIN/examples/fakesession" | wc -l)
[ "$alive" = 2 ] && pass "both sessions go on" || fail "both sessions go on: $alive running"
AX=$(smoke_window_x "Alpha - rustytsc")
click "$((AX + MENU_DX))" "$MENU_Y"; click "$((AX + TO_TAB_DX))" "$TO_TAB_Y"; sleep 1
has_window "$MANAGER" && ! has_window "Alpha - rustytsc" && pass "Alpha's Move to Tab brings the manager back" || fail "Alpha's Move to Tab: windows are [$(smoke_windows | tr '\n' ';')]"
# Charlie's window out of the way, so the manager fills the output again.
swaymsg '[title="Charlie - rustytsc"] move scratchpad' > /dev/null; sleep 1
mark; close_manager
grep -aq "manager: closing with 1 tab(s) open asks first" "$W/app.log" && pass "closing with one tab asks" || fail "closing with one tab asks: no question in the log"
grim -s 0.5 "$W/question.png"
answer disconnect D
expect "Disconnect ends Alpha only" "fake alpha.invalid: Disconnect" "fake alpha.invalid: ended"
alive=$(smoke_mine "^$BIN/examples/fakesession" | wc -l)
[ "$alive" = 1 ] && has_window "Charlie - rustytsc" && ! has_window "$MANAGER" && pass "Charlie's window stays, the manager closed" || fail "after Disconnect: $alive running, windows [$(smoke_windows | tr '\n' ';')]"

# 11. A tab with no entry in the tree stays reachable (review finding #19): a file's
# connection in a tab, then Alpha's; Alpha's tab closed leaves the file's shown, and the
# Active sessions row's Show brings it back from Bravo's details. Told apart by the
# fakes' colours, read at one point of the tab.
smoke_kill TERM "^$BIN/rustytsc " && sleep 1
smoke_kill TERM "^$BIN/examples/fakesession"; sleep 0.5
mv "$W/app.log" "$W/app-1.log"
mkdir -p "$W/config/rustytsc"
printf 'files_open = "tab"\n' > "$W/config/rustytsc/app.toml"
printf 'full address:s:delta.invalid\r\nscreen mode id:i:1\r\n' > "$W/rdp/Delta.rdp"
GDK_BACKEND=wayland setsid nohup "$BIN/rustytsc" --new-instance --session-output=inherit --session-binary="$BIN/examples/fakesession" "$W/rdp/Delta.rdp" > "$W/app.log" 2>&1 < /dev/null &
for _ in $(seq 25); do grep -aq "^fake delta.invalid: connected" "$W/app.log" && has_window "$MANAGER" && break; sleep 0.2; done
sleep 1
# alt CODE: Alt and that key, as a person presses them.
alt() { timeout 10 "$W/vk" s300 +56 m8 s100 +"$1" s50 -"$1" s50 m0 -56 s300; }
px() { grim -t ppm -g "960,540 1x1" - | tail -c 3 | od -An -tu1 | xargs; }
DELTA=$(px)
click 100 "${ROW_Y[0]}" 2; sleep 1.5
ALPHA=$(px)
[ -n "$DELTA" ] && [ "$DELTA" != "$ALPHA" ] && pass "the file's tab, then Alpha's (colours $DELTA, $ALPHA)" || fail "two tabs: colours [$DELTA] [$ALPHA]"
alt 2; sleep 0.5; first=$(px); alt 3; sleep 0.5
[ "$first" = "$DELTA" ] && [ "$(px)" = "$ALPHA" ] && pass "Alt+1 and Alt+2 go to the first tab and the second" || fail "Alt+1 showed [$first], Alt+2 [$(px)]"
mark; click "$ALPHA_CLOSE_X" "$BAR_Y"
expect "Alpha's ✕ disconnects Alpha" "fake alpha.invalid: Disconnect" "fake alpha.invalid: ended"
sleep 0.5
[ "$(px)" = "$DELTA" ] && pass "the file's tab stays shown (it has no entry)" || fail "after Alpha's tab closed: [$(px)], not the file's [$DELTA]"
click 100 "${ROW_Y[1]}"; sleep 1
grim -s 0.5 "$W/details.png"
now=$(px)
[ "$now" != "$DELTA" ] && [ "$now" != "$ALPHA" ] && pass "Bravo's details" || fail "Bravo clicked: [$now]"
click "$SHOW_X" "$SHOW_Y"; sleep 1
[ "$(px)" = "$DELTA" ] && pass "Active sessions' Show brings the file's tab back" || fail "Show: [$(px)], not the file's [$DELTA]"

# 12. Alt and a letter that one of the manager's own buttons has underlined.
smoke_kill TERM "^$BIN/rustytsc " && sleep 1
smoke_kill TERM "^$BIN/examples/fakesession"; sleep 0.5
mv "$W/app.log" "$W/app-2.log"
XDG_DATA_HOME=$W/data-empty GDK_BACKEND=wayland setsid nohup "$BIN/rustytsc" --new-instance --session-output=inherit --session-binary="$BIN/examples/fakesession" "$W/rdp/Delta.rdp" > "$W/app.log" 2>&1 < /dev/null &
for _ in $(seq 50); do grep -aq "^fake delta.invalid: connected" "$W/app.log" && has_window "$MANAGER" && break; sleep 0.2; done
sleep 1
click 960 540
grim -s 0.5 "$W/no-connections.png"
# keys: the keys the fakes were told of since the mark, "+CODE" down and "-CODE" up.
keys() { tail -n +"$((MARK + 1))" "$W/app.log" | grep -a "^fake .*: Key " | sed -E 's/.*code: ([0-9]+), pressed: true.*/+\1/; s/.*code: ([0-9]+), pressed: false.*/-\1/' | xargs; }
DELTA=$(px)
for k in "F 33" "N 49" "I 23"; do
    set -- $k
    mark; alt "$2"; sleep 0.5
    [ "$(keys)" = "+56 +$2 -$2 -56" ] && pass "Alt+$1 in a tab goes to the remote computer" || fail "Alt+$1 in a tab: the remote computer got [$(keys)]"
done
mark; timeout 10 "$W/vk" s300 +56 m8 s100 +33 s50 m0 -56 s50 -33 s300; sleep 0.3
[ "$(keys)" = "+56 +33 -56 -33" ] && pass "with Alt let go first, no key stays down" || fail "Alt let go before F: the remote computer got [$(keys)]"
# (The Statistics button has the keyboard once clicked.)
click "$STATS_X" "$BAR_Y"
mark; alt 49; sleep 1
[ "$(px)" != "$DELTA" ] && [ -z "$(keys)" ] && pass "Alt+N outside the tab is the manager's New Connection" || fail "Alt+N outside the tab: the remote computer got [$(keys)], the tab's middle is [$(px)]"
grim -s 0.5 "$W/alt-n.png"

kill "$WATCHDOG" 2>/dev/null
if [ "$KEEP" = --keep ]; then
    # Left running on purpose: not stopped at the exit (headless-env keeps it all).
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY XDG_DATA_HOME=$XDG_DATA_HOME XDG_CONFIG_HOME=$XDG_CONFIG_HOME, logs in $W"
else
    stop
fi
[ $FAILED = 0 ] && echo "all passed (the buttons: $W/toolbar.png, the question: $W/question.png)" || echo "some failed (logs in $W)"
exit $FAILED
