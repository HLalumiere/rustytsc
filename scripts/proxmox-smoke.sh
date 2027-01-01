#!/usr/bin/env bash
# Smoke test for the consoles of Proxmox VE ("vnc proxmox machine"): rustytsc-session
# against a stand-in for Proxmox's API (crates/proxmox/examples/standin.rs, which takes and
# answers what Proxmox VE 9.3.1 does) in front of TigerVNC's Xvnc, in a headless sway. No
# remote computer, and no Proxmox.
#
# What it checks:
#   - a machine named by its number, and a container by its name, show their console, pixel
#     for pixel, and take keys; the window names the machine, and doesn't say "Not encrypted";
#   - a certificate nobody vouches for is asked about before anything is sent, and not
#     connected to with nobody to ask;
#   - an API token signs in; a wrong password, a machine that is off and one that isn't
#     there end it with a sentence and exit 1;
#   - on a terminal: the certificate, the account, a second factor's code (a wrong one is
#     asked for again), and the password remembered for every machine of that server;
#   - a connection that breaks is made again with nobody asked: with the same sign-in, and
#     with the password held for the session where that has run out;
#   - a machine that is shut down ends the session, which says so.
#
# Usage: scripts/proxmox-smoke.sh [--keep]
#   It runs itself inside tests/smoke/headless-env.sh. Build first:
#   scripts/cargo.sh build --workspace --bins --examples. Logs and pictures in /tmp/rt-proxmox
#   (SMOKE_DIR). Needs tigervnc-standalone-server, xsetroot, xev and grim. Without Xtigervnc the
#   whole script is skipped, or fails where SMOKE_REQUIRE_XVNC is set.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-proxmox}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
source "$ROOT/tests/smoke/input.sh"
VNC_DISPLAY=${VNC_DISPLAY:-74}
VNC_PORT=$(( 5900 + VNC_DISPLAY ))
# Five stand-ins: one that lasts, two whose first console breaks (one for a token), one that
# forgets every sign-in as it does, and one whose machines are shut down then.
PVE=8974 PVE_BREAKS=8975 PVE_FORGETS=8976 PVE_STOPS=8977 PVE_TOKEN=8978
PASSWORD=smoke123

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
if ! command -v Xtigervnc > /dev/null; then
    [ -z "${SMOKE_REQUIRE_XVNC:-}" ] || { fail "no Xtigervnc on this machine, where SMOKE_REQUIRE_XVNC requires it"; exit 1; }
    echo "SKIP: no Xtigervnc on this machine (tigervnc-standalone-server): nothing checked"
    exit 0
fi
for f in rustytsc-session examples/standin; do
    [ -x "$BIN/$f" ] || { echo "$BIN/$f is missing: scripts/cargo.sh build --workspace --bins --examples"; exit 2; }
done
for tool in grim swaymsg python3 vncpasswd xsetroot xev stdbuf; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

PIDS=
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    kb_stop
    drop_pointer
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "^$BIN/rustytsc-session "
    kill $PIDS 2> /dev/null
    smoke_end "${XVNC_PID:-}"
    smoke_stop_sway
}
trap 'echo "interrupted: stopping"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
smoke_build_helpers || exit 2
smoke_start_sway < /dev/null || exit 2
smoke_watchdog 120
kb_start || { echo "vk didn't start"; exit 2; }
keep_pointer

# wait_for FILE ERE SECS: until a line of the file matches.
wait_for() {
    local i
    for i in $(seq $(( $3 * 10 ))); do grep -aqE -- "$2" "$1" 2> /dev/null && return 0; sleep 0.1; done
    return 1
}
on_x() { env -u WAYLAND_DISPLAY DISPLAY=":$VNC_DISPLAY" "$@"; }

printf '%s\n' "$PASSWORD" | vncpasswd -f > "$W/passwd" 2> /dev/null; chmod 600 "$W/passwd"
env -u WAYLAND_DISPLAY Xtigervnc ":$VNC_DISPLAY" -rfbport "$VNC_PORT" -localhost=1 -geometry 800x600 -depth 24 -AlwaysShared \
    -AcceptSetDesktopSize=0 -SecurityTypes VncAuth -PasswordFile "$W/passwd" -desktop "smoke desktop" -noreset -Log "*:stderr:100" > "$W/xvnc.log" 2>&1 &
XVNC_PID=$!
wait_for "$W/xvnc.log" "Listening for VNC connections" 10 && on_x xsetroot -solid '#205080' || { echo "Xvnc didn't start:"; tail -5 "$W/xvnc.log"; exit 2; }
(exec env -u WAYLAND_DISPLAY DISPLAY=":$VNC_DISPLAY" stdbuf -oL xev -geometry 200x200+20+20 > "$W/xev.log" 2>&1) &
PIDS+=" $!"
standin() { local name=$1; shift; stdbuf -oL "$BIN/examples/standin" "$1" "$VNC_PORT" "$PASSWORD" "${@:2}" > "$W/$name.log" 2>&1 & PIDS+=" $!"; }
standin pve $PVE
standin pve-breaks $PVE_BREAKS --break=2500
standin pve-forgets $PVE_FORGETS --break=2500 --forget
standin pve-stops $PVE_STOPS --break=2500 --off
standin pve-token $PVE_TOKEN --break=2500
for name in pve pve-breaks pve-forgets pve-stops pve-token; do wait_for "$W/$name.log" "^listening" 5 || { echo "$name didn't start"; cat "$W/$name.log"; exit 2; }; done
print_of() { sed -n 's/^listening: certificate //p' "$W/$1.log"; }

# file_for NAME MACHINE PORT
file_for() { printf 'full address:s:vnc://127.0.0.1:%s\nvnc proxmox machine:s:%s\nscreen mode id:i:1\n' "$3" "$2" > "$W/$1.rustytsc"; }
# session NAME USER PASSWORD ARGS...: in the background, with nobody to ask. Sets SPID.
session() {
    local name=$1 user=$2 password=$3
    shift 3
    setsid timeout 60 "$BIN/rustytsc-session" "$W/$name.rustytsc" --trust-file --debug=vnc --credentials-fd=9 "$@" \
        9< <(printf '%s\n%s\n' "$user" "$password") < /dev/null > "$W/$name.log" 2>&1 &
    SPID=$!
}
UP="signed in to the remote computer"
titles() { swaymsg -t get_tree | python3 -c 'import json,sys
def walk(n):
    if n.get("app_id") == sys.argv[1]: print(n.get("name"))
    for c in n.get("nodes", []) + n.get("floating_nodes", []): walk(c)
walk(json.load(sys.stdin))' "$APP_ID"; }
# close NAME PID: its window is closed, and it ends well.
close() {
    local rc
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
    wait "$2"; rc=$?
    [ "$rc" = 0 ] && pass "$1: ends when its window is closed" || { fail "$1: exit $rc"; tail -4 "$W/$1.log"; }
}

# --- Those that don't connect, all at once: each with its reason ---------------------
file_for stranger 100 $PVE; session stranger root@pam made-up-word; P1=$SPID
file_for wrong 100 $PVE; session wrong root@pam not-it --cert-fingerprint="$(print_of pve)"; P2=$SPID
file_for off off $PVE; session off root made-up-word --cert-fingerprint="$(print_of pve)"; P3=$SPID
file_for nas nas $PVE; session nas root made-up-word --cert-fingerprint="$(print_of pve)"; P4=$SPID
# ends NAME PID WHAT: exit 1, and WHAT in its log.
ends() {
    local rc
    wait "$2"; rc=$?
    [ "$rc" = 1 ] && grep -aqE -- "$3" "$W/$1.log" && pass "$1: not connected (exit 1), and why" || { fail "$1: exit $rc, or no reason given"; tail -4 "$W/$1.log"; }
    grep -aq "$UP" "$W/$1.log" && fail "$1: it connected"
}
ends stranger $P1 "The connection needs an answer from you"
ends wrong $P2 "Connection failed: Proxmox didn't accept the sign-in \(authentication failure\)"
ends off $P3 "Connection failed: Proxmox: 101 \(off\) isn't running"
ends nas $P4 "Connection failed: Proxmox: it shows this account no machine nas, only 100 \(try\), 101 \(off\), 200 \(box\)"
[ "$(grep -c "access/ticket" "$W/pve.log")" = 3 ] && pass "the server nobody vouches for got no password" || fail "sign-ins at the stand-in: $(grep -c "access/ticket" "$W/pve.log"), not 3"

# --- A machine by its number: the picture, a key, the title -----------------------------
file_for number 100 $PVE
session number root@pam made-up-word --cert-fingerprint="$(print_of pve)"
if wait_for "$W/number.log" "$UP" 15; then
    pass "a machine named by its number shows its console"
    sleep 1.5
    grim -t ppm -o HEADLESS-1 "$W/number.ppm"
    out=$(python3 "$ROOT/tests/smoke/pix.py" "$W/number.ppm" near 600 450 1500 900 32 80 128 6 0.99 2>&1) && pass "its picture is the server's ($out)" || fail "the picture: $out"
    T=$(titles)
    [ "$T" = "100 on 127.0.0.1 - Remote Desktop Connection" ] && pass "the title names the machine, and no want of encryption" || fail "the title is '$T'"
    tap 240 200 # (the desktop fills the output: inside xev's window)
    sleep 0.3
    kb +30 -30
    wait_for "$W/xev.log" "keysym 0x61, a\)" 5 && pass "a key arrives" || fail "no key arrived"
    close number $SPID
else
    fail "number: no sign-in"; tail -5 "$W/number.log"
fi

# --- A container by its name, with an API token -------------------------------------------
file_for token box $PVE
session token 'ada@pve!rt' made-up-secret --cert-fingerprint="$(print_of pve)"
if wait_for "$W/token.log" "$UP" 15 && grep -aq "the console of 200 (box)" "$W/token.log"; then
    pass "an API token shows a container named by its name"
    sleep 0.5
    close token $SPID
else
    fail "token: no sign-in"; tail -5 "$W/token.log"
fi

# --- On a terminal: every question once, and none the next time --------------------------
# terminal NAME ANSWERS... -- ARGS...
terminal() {
    local name=$1 answers=()
    shift
    while [ "$1" != -- ]; do answers+=("$1"); shift; done
    shift
    python3 "$ROOT/tests/smoke/pty-run.py" "$W/$name.log" 40 "${answers[@]}" -- "$BIN/rustytsc-session" "$W/$name.rustytsc" --trust-file --debug=vnc "$@" 9<&- &
    SPID=$!
}
file_for asked 100 $PVE
terminal asked --answer "Connect anyway?" a --answer "Username" grace@pve --answer "Password" made-up-word --answer "Remember" y \
    --answer "Code" 000000 --answer "Code" "123 456" --
if wait_for "$W/asked.log" "$UP" 20; then
    pass "the certificate, the account and the second factor are asked about, a wrong code again"
    grep -aq "tty: That was not accepted. Try again." "$W/asked.log" && pass "and the wrong one is said to be" || fail "no word that the first code was wrong"
    sleep 1
    close asked $SPID
else
    fail "asked: no sign-in"; tail -12 "$W/asked.log"
fi
file_for kept box $PVE
terminal kept --answer "Code" 123456 --
if wait_for "$W/kept.log" "$UP" 20; then
    pass "another machine of that server: only the code is asked for"
    sleep 0.5
    close kept $SPID
else
    fail "kept: no sign-in"; tail -12 "$W/kept.log"
fi

# --- Connections that break ------------------------------------------------------------------
file_for breaks 100 $PVE_BREAKS; session breaks root made-up-word --cert-fingerprint="$(print_of pve-breaks)"; P1=$SPID
file_for forgets 100 $PVE_FORGETS; session forgets root made-up-word --cert-fingerprint="$(print_of pve-forgets)"; P2=$SPID
file_for stops 100 $PVE_STOPS; session stops root made-up-word --cert-fingerprint="$(print_of pve-stops)"; P3=$SPID
file_for by-token 100 $PVE_TOKEN; session by-token 'ada@pve!rt' made-up-secret --cert-fingerprint="$(print_of pve-token)"; P4=$SPID
for name in breaks forgets by-token; do
    wait_for "$W/$name.log" "^reconnected" 20 && pass "$name: a connection that breaks is made again with nobody asked" || { fail "$name: not made again"; tail -8 "$W/$name.log"; }
done
[ "$(grep -c "access/ticket" "$W/pve-breaks.log")" = 1 ] && pass "breaks: by the sign-in there was" || fail "breaks: signed in $(grep -c "access/ticket" "$W/pve-breaks.log") times"
grep -aq "the sign-in has run out" "$W/forgets.log" && [ "$(grep -c "access/ticket" "$W/pve-forgets.log")" = 2 ] && pass "forgets: signed in again with the password held for the session" || fail "forgets: signed in $(grep -c "access/ticket" "$W/pve-forgets.log") times"
[ "$(grep -ac "^keyring: signing in again" "$W/by-token.log")" = 1 ] && pass "by-token: with the token's secret from the keyring: the session keeps none" || fail "by-token: the secret didn't come from the keyring"
ends_after() { wait "$2"; [ $? = 1 ] && grep -aq "$UP" "$W/$1.log" && grep -aqF -- "$3" "$W/$1.log" && pass "$1: $4" || { fail "$1: $4"; tail -6 "$W/$1.log"; }; }
ends_after stops $P3 "Proxmox: 100 (try) isn't running" "a machine that is shut down ends it, and it says so"
swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
wait $P1 $P2 $P4
case $(timeout 20 python3 "$ROOT/tests/smoke/held.py" 2> /dev/null) in
    0) pass "nothing is held in the keyring once the sessions have ended" ;;
    "") echo "SKIP: no Python binding for the keyring: what it holds" ;;
    *) fail "the keyring holds a password still" ;;
esac
grep -l "panicked" "$W"/*.log && fail "something panicked"
[ "$FAILED" = 0 ] && echo "All passed."
exit $FAILED
