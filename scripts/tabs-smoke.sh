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
# Clicks through a virtual pointer:
#   1. a double-click on each connection: three tabs, one set of buttons;
#   2. Statistics with Charlie shown: only Charlie's session is told (on);
#   3. Alpha's tab, Statistics: Alpha is told on (the button followed the tab: off);
#   4. Charlie's tab, Statistics: Charlie is told off (the button showed it on);
#   5. Bravo's tab, Send Ctrl+Alt+Del: only Bravo gets it;
#   6. Bravo's own ✕ on its tab: only Bravo disconnects, two tabs stay.
# A picture of the chosen tab's ✕ and the buttons goes to /tmp/rt-tabs/toolbar.png. Clicks are at fixed points
# of the 1600x1000 output: a change in the tree or tab bar layout needs them updated
# (--keep leaves everything running; take a picture with grim to look). Interrupted, or
# past 3 minutes, it stops the app and sway, and removes the throwaway directory and its
# keyring entry. Build first: scripts/cargo.sh build -p rustytsc --bins --examples.
set -u
KEEP=${1:-}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=/tmp/rt-tabs
FAILED=0
source "$ROOT/tests/smoke/headless-sway.sh"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }

for f in "$BIN/rustytsc" "$BIN/examples/fakesession" "$BIN/examples/forgetdir"; do
    [ -x "$f" ] || { echo "$f is missing: scripts/cargo.sh build -p rustytsc --bins --examples"; exit 2; }
done

stop() {
    pkill -TERM -f "$BIN/rustytsc --new-instance --session-output=inherit --session-binary=$BIN/examples/fakesession" 2>/dev/null && sleep 1
    pkill -f "^$BIN/examples/fakesession" 2>/dev/null
    smoke_stop_sway
    [ -d "$W/data" ] && "$BIN/examples/forgetdir" "$W/data" > /dev/null
}

trap 'echo "interrupted: stopping the app and sway"; stop; exit 130' INT TERM
( sleep 180; echo "FAIL: over 3 minutes, stopping"; kill -TERM $$ ) &
WATCHDOG=$!

[ -d "$W/data" ] && "$BIN/examples/forgetdir" "$W/data" > /dev/null
rm -rf "$W"; mkdir -p "$W/rdp" "$W/config"
smoke_build_helpers || exit 2
for n in Alpha Bravo Charlie; do
    printf 'full address:s:%s.invalid\r\nscreen mode id:i:1\r\n' "$(echo "$n" | tr A-Z a-z)" > "$W/rdp/$n.rdp"
done
export XDG_DATA_HOME=$W/data XDG_CONFIG_HOME=$W/config
"$BIN/rustytsc" --import="$W/rdp/Alpha.rdp" --import="$W/rdp/Bravo.rdp" --import="$W/rdp/Charlie.rdp" < /dev/null > "$W/import.log" 2>&1
grep -q "3 connections added" "$W/import.log" || { echo "the import failed (see $W/import.log)"; stop; exit 2; }
smoke_start_sway < /dev/null || { stop; exit 2; }
GDK_BACKEND=wayland setsid nohup "$BIN/rustytsc" --new-instance --session-output=inherit --session-binary="$BIN/examples/fakesession" --manager > "$W/app.log" 2>&1 < /dev/null &
sleep 4

# The tree's rows and the tab bar's buttons (full-size output pixels).
ROW_Y=(114 152 190)
TAB_X=(492 830 1168)
# Bravo's own close button (a tab shows one when chosen).
BRAVO_CLOSE_X=982

mark() { MARK=$(wc -l < "$W/app.log"); }
# What the fakes were told since the mark (not focus, clipboard, size or the pointer).
told() { tail -n +"$((MARK + 1))" "$W/app.log" | grep -a "^fake " | grep -avE ": (Focus|ClipOffer|Size|Key|Button|Axis) "; }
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
alive=$(pgrep -fc "^$BIN/examples/fakesession")
[ "$alive" = 2 ] && pass "two sessions left (Alpha, Charlie)" || fail "two sessions left: $alive running"

kill "$WATCHDOG" 2>/dev/null
if [ "$KEEP" = --keep ]; then
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY XDG_DATA_HOME=$XDG_DATA_HOME XDG_CONFIG_HOME=$XDG_CONFIG_HOME, logs in $W"
else
    stop
fi
[ $FAILED = 0 ] && echo "all passed (the buttons: $W/toolbar.png)" || echo "some failed (logs in $W)"
exit $FAILED
