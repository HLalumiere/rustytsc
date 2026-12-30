#!/usr/bin/env bash
# Smoke test for a reconnect, without a remote computer: rustytsc-session against
# rt-server, our own test server on this machine (tests/smoke/rt-server.sh), with its
# sound, clipboard and devices modules (tests/testserver/rt-sound.c, rt-clip.c,
# rt-devices.c). The connection breaks under the session, as on a network failure, and
# every channel is checked again on the connection that comes back. Checked from the
# session's log, the server's, the headless sway's clipboard (wl-copy, wl-paste) and the
# session's processes. These are the live cases (tests/live/cases.toml) it stands in for:
#   A24  sound, clipboard and drives after a reconnect, with the auto-reconnect session's
#        file (the clipboard and all drives, --allow=clipboard,drives) on a throwaway
#        home folder (HOME). Before the break: the server's sound blocks (silence) are
#        confirmed played by the client, text crosses both ways exactly, and the home
#        drive is announced and listed. Then --test-drop=tcp:N shuts the session's TCP
#        socket down N seconds after sign-in, as in the live runner's session ("test:
#        cut 1 TCP socket(s) to the server"), and the session reconnects by itself
#        ("reconnecting: attempt 1 of 20", "reconnected"): exactly one new connection is
#        activated at the server (an attempt that ends before that would not count), the
#        same process all along. On the new connection, by its number (@N) and from its
#        own lines only: sound plays again, the text copied here before the break pastes
#        there with no new copy, new text crosses both ways, the home drive is announced
#        again and a file made after the break is in its listing. The old connection's
#        number takes no command any more. It ends cleanly (exit 0), with no panic.
#   U30  a session in a tab of the manager (the real app, its connection imported) through
#        a relay (tests/smoke/ses-relay.py) that cuts the connection and refuses the next
#        ones for some seconds: over the tab's last picture, which stays as it was around
#        it, "Reconnecting to" with the attempt, counting up (the app's lines, and the
#        pictures of two attempts differ there and nowhere else); once the relay lets
#        connections through again the notice goes, the picture is the one from before,
#        pixel for pixel, and nobody was asked for a password a second time.
#   U31  the computer restarts under U30's tab (ERRINFO 1A, then the relay cut and back):
#        "Please wait" until it was seen to go and come back, then connected again with the
#        credentials held; after a minute, whether to wait on, which closes by itself if it
#        comes back meanwhile; Cancel ends it, silently.
# What stays live: sound heard again (a browser keeps its old audio device), Windows'
# clipboard and Explorer's This PC, a real network break (Wi-Fi, a VPN), and a server that
# keeps the session for an auto-reconnect cookie (rt-server has none: each reconnect signs
# in again). That second sign-in is with the credentials the keyring holds for the
# session's length: one set while it runs, none after it.
#
# Usage: scripts/reconnect-smoke.sh [--keep]
#   CASES="A24" or "U30" runs only that ("U31": U30 too, 3.5 minutes more). It runs itself inside tests/smoke/headless-env.sh.
#   Build first: scripts/cargo.sh build -p rustytsc-session -p rustytsc; rt-server builds itself
#   (scripts/test-server.sh --build-rt-server). Needs wl-clipboard. Logs in
#   /tmp/rt-reconnect (SMOKE_DIR), the server on 127.0.0.1:33897 (RT_PORT), U30's relay 200 above; the session's
#   TMPDIR and XDG_CACHE_HOME are under it. The break comes RECONNECT_DROP_AFTER seconds
#   (20, 15 at least) after sign-in, on a timer (the panel has no "cut now"): the checks
#   before it, about 7 s here, must be done by then, else FAILs. RECONNECT_BY=server:
#   rt-server ends the connection instead ("drop": no PDU, its socket closed), once the
#   checks before are done. The server plays silence only (never --sound-tone), to any
#   sound server (the run's own PipeWire on CI, WSLg's PulseAudio on WSL). With none at
#   all the player can't open: whether it opens, and the blocks' delay, are SKIPs, FAILs
#   where SMOKE_REQUIRE_PIPEWIRE is set (CI: there must be one).
#   The controls, each of which must fail: RECONNECT_BREAK=oldconn aims the checks after
#   the reconnect at the old connection's number; =stale copies no new text after it (the
#   old text is all there is); =nodrop breaks nothing (in U30 too).
#   Interrupted (INT, TERM, a hangup), past 7 minutes, or ended early by an error, it
#   stops the session, wl-copy, the keyboard and pointer, the server and sway, and
#   unmounts what FUSE mounts a session killed outright leaves in its folder.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# Inside the headless environment; --keep keeps it too (its bus, folders and sway).
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-reconnect}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
DROP_AFTER=${RECONNECT_DROP_AFTER:-20}
BY=${RECONNECT_BY:-client}
BREAK=${RECONNECT_BREAK:-}
source "$ROOT/tests/smoke/headless-sway.sh"
RT_PORT=${RT_PORT:-33897}
source "$ROOT/tests/smoke/rt-server.sh"
source "$ROOT/tests/smoke/input.sh"
DATA="python3 $ROOT/tests/smoke/clipdata.py"
PIX="python3 $ROOT/tests/smoke/pix.py"
GRID="python3 $ROOT/tests/smoke/grid.py"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
skip() { echo "SKIP: $*"; }
for c in ${CASES:-}; do [[ $c = A24 || $c = U30 || $c = U31 ]] || { echo "CASES: no case $c here (these are: A24 U30 U31)"; exit 2; }; done
want() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }
case "$BY/$BREAK" in
    client/ | server/ | client/oldconn | client/stale | client/nodrop) ;;
    *) echo "RECONNECT_BY is client or server; RECONNECT_BREAK oldconn, stale or nodrop (with client)"; exit 2 ;;
esac
[[ "$DROP_AFTER" =~ ^[0-9]+$ ]] && [ "$DROP_AFTER" -ge 15 ] && [ "$DROP_AFTER" -le 120 ] \
    || { echo "RECONNECT_DROP_AFTER is seconds, 15 to 120 (the checks before take about 7)"; exit 2; }
for b in rustytsc-session rustytsc; do
    [ -x "$BIN/$b" ] || { echo "$BIN/$b is missing: scripts/cargo.sh build -p rustytsc-session -p rustytsc"; exit 2; }
done
for tool in grim swaymsg python3 openssl gcc stdbuf wl-copy wl-paste; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

# FUSE mounts in the run's folder (the clipboard's: a session killed outright leaves its own).
unmount_ours() {
    local m
    for m in $(awk -v w="$W/" 'index($2, w) == 1 { print $2 }' /proc/mounts); do
        fusermount3 -u -z "$m" 2> /dev/null || fusermount -u -z "$m" 2> /dev/null
    done
}
# U30's relay: its commands go down RELAY_IN; closing that ends it.
relay_stop() {
    [ -n "${RELAY_PID:-}" ] || return 0
    exec {RELAY_IN}>&-
    kill "$RELAY_PID" 2> /dev/null
    RELAY_PID=
}
# Only this run's session (see smoke_kill), wl-copy's, the keyboard and pointer, the
# server and sway. Once, and whole: the signal traps run it, then the exit trap again.
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "^$BIN/rustytsc "
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "^$BIN/rustytsc "
    smoke_kill KILL "^$BIN/rustytsc-session "
    smoke_kill TERM "^wl-(copy|paste)( |$)"
    kb_stop; drop_pointer
    smoke_kill TERM "^(timeout [0-9]+ )?$W/v[kp] "
    relay_stop
    rt_stop_server
    unmount_ours
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the session, the server and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

unmount_ours
rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
mkdir -p "$W/home" "$W/tmp" "$W/cache"
smoke_build_helpers || exit 2
rt_build_server || exit 2
smoke_start_sway < /dev/null || { stop; exit 2; }
SECS=420
RT_LIFETIME=$(( SECS + 60 ))
[ "$KEEP" = --keep ] && RT_LIFETIME=3600
rt_start_server --nla --display-grid || { stop; exit 2; }
smoke_watchdog "$SECS"
# A keyboard and a pointer that stay: the focused session hears of the local selection,
# and a click gives it the input serial its own selection needs.
kb_start || { echo "vk didn't start"; stop; exit 2; }
keep_pointer

# --- Helpers -----------------------------------------------------------------------------

expect() {
    local what=$1
    shift
    if "$@"; then pass "$what"; else fail "$what"; fi
}
not() { ! "$@"; }
counted() { [ "$3" = "$2" ] && pass "$1" || fail "$1 ($3, not $2)"; }
mark() { wc -l < "$1"; }
since() { tail -n +"$(( $2 + 1 ))" "$1"; }
# The server's lines since FROM (the session's start; after the reconnect, the new
# connection's first line): no check after it can be met by the old connection's lines.
srv() { since "$W/rt-server.log" "$FROM"; }
srv_grep() { srv | grep -aqE -- "$1"; }
srv_wait() {
    local i
    for i in $(seq $(( ${2:-10} * 5 ))); do srv_grep "$1" && return 0; sleep 0.2; done
    return 1
}
has() { grep -aqF -- "$1" "$LOG"; }
# log_wait RE SECS [MARK]: the session's log has a line matching after MARK.
log_wait() {
    local i
    for i in $(seq $(( $2 * 5 ))); do since "$LOG" "${3:-0}" | grep -aqE -- "$1" && return 0; sleep 0.2; done
    return 1
}
# This run's session processes (not timeout's), their pids.
session_pids() { smoke_mine "^$BIN/rustytsc-session " | tr '\n' ' ' | sed 's/ $//'; }
# same_process WHAT: one session process after sign-in (PIDS), and it is the one there now.
same_process() {
    local now; now=$(session_pids)
    [[ "$PIDS" =~ ^[0-9]+$ ]] && [ "$now" = "$PIDS" ] && pass "$1 (pid $PIDS)" || fail "$1 (pid '$PIDS' after sign-in, '$now' now)"
}
centre() {
    swaymsg -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("app_id") == sys.argv[1]:
        r = n["rect"]; print(r["x"] + r["width"] // 2, r["y"] + r["height"] // 2); sys.exit(0)
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin)); sys.exit(1)' "$APP_ID"
}
# focus: a click in the session's window (the keyboard, and a fresh input serial).
focus() { local xy; xy=$(centre) || return 1; tap $xy; }
# stale WHAT: RECONNECT_BREAK=stale, and a check after the reconnect (nothing new copied).
stale() { [ "$BREAK" = stale ] && [[ "$1" == *after* ]]; }

# A sound server for the player, any (the run's own, or the desktop's on WSL): it gets
# silence only, never a tone.
SOUND=
pactl info > /dev/null 2>&1 && SOUND=1
[ -S "${XDG_RUNTIME_DIR:-/nonexistent}/pipewire-0" ] && SOUND=1
NO_SOUND="no sound server at all (pactl info fails): the player can't open"
# required WHAT WHY: a check that needs a sound server, without one: a SKIP, or a FAIL
# where SMOKE_REQUIRE_PIPEWIRE says there is one (CI).
required() {
    if [ -n "${SMOKE_REQUIRE_PIPEWIRE:-}" ]; then fail "$1: $2, where SMOKE_REQUIRE_PIPEWIRE requires one"; else skip "$1 ($2)"; fi
}
# The player's line: "audio: RATE Hz, CH channel(s), buffer up to MS ms, through OUTPUT".
PLAYER_RE='^audio: [0-9]+ Hz, [0-9]+ channel\(s\), buffer up to [0-9]+ ms, through '
# player_opens WHAT MARK: in the session's log after MARK, rdpsnd opens our device ("the
# server sends": its open(), whether or not a player opens), and with a sound server our
# player opens on it, with no "trying again" (it failed).
player_opens() {
    local what=$1 m=$2 line
    expect "$what: rdpsnd opens our device ('audio: the server sends WAVE_FORMAT_PCM, ...')" \
        log_wait "^audio: the server sends WAVE_FORMAT_PCM, " 5 "$m"
    [ -n "$SOUND" ] || { required "$what: our player opens" "$NO_SOUND"; return; }
    if log_wait "$PLAYER_RE" 8 "$m"; then
        pass "$what: our player opens ('$(since "$LOG" "$m" | grep -a -m1 -E "$PLAYER_RE")')"
    else
        fail "$what: our player doesn't open ($(since "$LOG" "$m" | grep -a '^audio: ' | grep -v ' ms: playing' | tail -2 | tr '\n' ';'))"
    fi
    line=$(since "$LOG" "$m" | grep -a -m1 -E '^audio: .*trying again every')
    [ -z "$line" ] || fail "$what: the player failed ('$line')"
}

# sound_plays C WHAT: the client's formats reach connection C, the server plays silence,
# and 3 s later every block sent was confirmed twice and played. FreeRDP's client confirms
# a block it has no player for too, but with no delay (rt-sound.c counts those), so with
# a sound server: none of those, and the last delay a buffer's (100 ms at least).
sound_plays() {
    local c=$1 what=$2 line b cf p u d
    srv_wait "^rt-server: connection $c: sound: client version [0-9]+, [1-9][0-9]* formats: " 10 \
        || { fail "$what: the client's sound formats never reached connection $c"; return 1; }
    pass "$what: the client joined rdpsnd on connection $c"
    rt_command "@$c sound start" "^rt-server: (connection $c: sound: start|control: no signed-in connection $c)" 5
    srv_wait "^rt-server: connection $c: sound: playing format [0-9]+ .*, silence, " 5 \
        || { fail "$what: connection $c doesn't play"; return 1; }
    sleep 3
    rt_command "@$c sound status" "^rt-server: connection $c: sound: status: " 5
    line=$(srv | grep -aE "^rt-server: connection $c: sound: status: " | tail -1)
    read -r b cf p u d <<< "$(sed -nE 's/.*played [0-9]+ ms, ([0-9]+) blocks, ([0-9]+) confirms, ([0-9]+) blocks played, ([0-9]+) with no delay, (delay ([0-9]+) ms|no delay).*/\1 \2 \3 \4 \6/p' <<< "$line")"
    if [ -z "${b:-}" ]; then
        fail "$what: no status from connection $c ('${line#*sound: }')"
    elif [ "$b" -le 3 ] || [ "$p" -lt $(( b - 3 )) ] || [ "$cf" -lt $(( 2 * p )) ]; then
        fail "$what: not every block confirmed twice ($b sent, $p confirmed played, $cf confirms)"
    elif [ -z "$SOUND" ]; then
        pass "$what: every block confirmed twice ($b sent, $cf confirms)"
        required "$what: played with a delay" "$NO_SOUND"
    elif [ "$u" -gt 0 ] || [ -z "${d:-}" ] || [ "$d" -lt 100 ]; then
        fail "$what: $u of $p blocks confirmed with no delay (no player), the last delay ${d:-none} ms (100 at least)"
    else
        pass "$what: every block confirmed twice and played ($b sent, $cf confirms, the last delay $d ms)"
    fi
}
# to_server C TEXT WHAT: TEXT copied here (wl-copy) reaches connection C exactly.
to_server() {
    local m
    focus
    m=$(mark "$W/rt-server.log")
    stale "$3" || printf '%s' "$2" | wl-copy
    clip_reaches "$1" "$2" "$3: local text" "$m"
}
# clip_reaches C TEXT WHAT MARK: the session offers text to connection C (in the server's
# log after MARK), and the server's paste gets TEXT's UTF-16 bytes (length and sha256).
clip_reaches() {
    local c=$1 text=$2 what=$3 m=$4 sha len got
    printf '%s' "$text" > "$W/clip.txt"
    read -r sha len < <($DATA unicode-sha "$W/clip.txt")
    for _ in $(seq 50); do
        since "$W/rt-server.log" "$m" | grep -aqE "^rt-server: connection $c: clip client formats: (.*, )?0xd(,|$)" && break
        sleep 0.2
    done
    m=$(mark "$W/rt-server.log")
    rt_command "@$c clip get 13" "^rt-server: (connection $c: clip (data |: )|control: no signed-in connection $c)" 10
    got=$(since "$W/rt-server.log" "$m" | grep -aE "^rt-server: (connection $c: clip|control: no signed-in)" | tail -1)
    grep -qF ": $len bytes sha256=$sha text=\"$text\"" <<< "$got" \
        && pass "$what reaches connection $c exactly (\"$text\")" \
        || fail "$what at connection $c: ${got:-nothing} (want $len bytes sha256=$sha)"
}
# from_server C TEXT WHAT: connection C's clipboard holds TEXT ("clip text"); the session
# takes it, and a local paste (wl-paste) has exactly those bytes.
from_server() {
    local c=$1 text=$2 what=$3 m
    printf '%s' "$text" > "$W/want.txt"
    focus
    m=$(mark "$W/rt-server.log")
    if ! stale "$what"; then
        rt_command "@$c clip text $text" "^rt-server: (connection $c: clip offered 1 formats|control: no signed-in connection $c)" 5
        for _ in $(seq 50); do
            since "$W/rt-server.log" "$m" | grep -aqE "^rt-server: connection $c: clip client took our formats$" && break
            sleep 0.2
        done
    fi
    for _ in $(seq 25); do [ "$(timeout 5 wl-paste -n -t 'text/plain;charset=utf-8' 2> /dev/null)" = "$text" ] && break; sleep 0.2; done
    timeout 20 wl-paste -n -t 'text/plain;charset=utf-8' > "$W/paste.txt" 2> "$W/paste.err"
    cmp -s "$W/want.txt" "$W/paste.txt" \
        && pass "$what: connection $c's text pastes here exactly (\"$text\")" \
        || fail "$what: connection $c's text pasted as \"$(head -c 200 "$W/paste.txt")\" (want \"$text\"; $(head -c 200 "$W/paste.err"))"
}
# drive_listed C FILE WHAT: the home drive reaches connection C, and its listing there
# has FILE.
drive_listed() {
    local c=$1 file=$2 what=$3 line
    srv_wait "^rt-server: connection $c: device drive home \(id [0-9]+\)$" 10 \
        && pass "$what: the home drive reaches connection $c" \
        || { fail "$what: no home drive at connection $c ($(srv | grep -a "connection $c: \(device\|rdpdr\)" | tail -2 | tr '\n' ';'))"; return 1; }
    rt_command "@$c drive list home" "^rt-server: (connection $c: drive (list home /: [0-9]+ entries|.*failed|busy|.*no such drive|.*no drives)|control: no signed-in connection $c)" 10
    line=$(srv | grep -aE "^rt-server: connection $c: drive (list home /: |busy|.*failed|.*no such drive|.*no drives)" | tail -1)
    srv_grep "^rt-server: connection $c: drive entry home /: ${file//./\\.}$" \
        && pass "$what: connection $c lists the home drive, $file there (${line#*: drive list home /: })" \
        || fail "$what: connection $c's listing of the home drive has no $file (${line:-no listing})"
}

# --- A24: sound, clipboard and drives after a reconnect ----------------------------------
if want A24; then
LOG=$W/A24.log
TAG=${SMOKE_RUN//./-}
echo "seeded before the session" > "$W/home/before-$TAG.txt"
# The auto-reconnect session's file and arguments (tests/live/cases.toml), the sound on
# (audiomode 0, the default), as the live runner starts it: untrusted, --connect-untrusted,
# the account on descriptor 9, and its panel's pipes (--test-fd: --test-drop needs them;
# opened read-write, they never end and need no process at their other end).
rt_rdp "$W/a24.rdp" "redirectclipboard:i:1" "drivestoredirect:s:*"
DROP=(--test-drop=tcp:"$DROP_AFTER")
{ [ "$BY" = server ] || [ "$BREAK" = nodrop ]; } && DROP=()
mkfifo "$W/panel-in" "$W/panel-out"
FROM=$(mark "$W/rt-server.log")
env HOME="$W/home" TMPDIR="$W/tmp" XDG_CACHE_HOME="$W/cache" setsid timeout $(( SECS - 20 )) "$BIN/rustytsc-session" "$W/a24.rdp" \
    --connect-untrusted --allow=clipboard,drives --cert-fingerprint="$RT_FP" /w:1280 /h:800 --debug=audio,clip \
    --credentials-fd=9 --test-fd=4,5 "${DROP[@]}" \
    9< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") 4<> "$W/panel-in" 5<> "$W/panel-out" < /dev/null > "$LOG" 2>&1 &
SPID=$!
if ! rt_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 40 || ! has "signed in to the remote computer"; then
    fail "A24: no sign-in"; tail -5 "$LOG"; stop; exit 1
fi
# --test-drop's timer starts at sign-in (crates/session/src/app.rs, schedule_test_drop).
T0=$SECONDS
for _ in $(seq 50); do centre > /dev/null && break; sleep 0.2; done
srv_wait "^rt-server: connection [0-9]+: activated$" 10 || { fail "A24: the server didn't activate the session"; stop; exit 1; }
C1=$(srv | grep -aoE "^rt-server: connection [0-9]+: activated$" | head -1 | grep -oE "[0-9]+")
PIDS=$(session_pids)
[[ "$PIDS" =~ ^[0-9]+$ ]] || fail "A24: one session process after sign-in (found '$PIDS')"
echo "--- before the break: connection $C1, session pid $PIDS"
LMARK=$(mark "$LOG")
sound_plays "$C1" "A24 before"
player_opens "A24 before" "$LMARK"
srv_wait "^rt-server: connection $C1: clip client formats: " 10 || fail "A24 before: the clipboard channel didn't start on connection $C1"
# The server's text first, then ours: what is copied here at the break is wl-copy's,
# for the new connection to be offered with no new copy.
from_server "$C1" "before the break, from there: déjà vu 🦀 $TAG" "A24 before"
COPIED="before the break, from here: Ça va? $TAG"
to_server "$C1" "$COPIED" "A24 before"
drive_listed "$C1" "before-$TAG.txt" "A24 before"
# All before the client's own cut, so that it falls in the middle of no check (the
# server's drop and =nodrop wait for them).
if [ ${#DROP[@]} -gt 0 ]; then
    expect "A24: the checks before the break done in time ($(( SECONDS - T0 )) s of $DROP_AFTER after sign-in)" not has "test: cut"
else
    echo "--- the checks before the break took $(( SECONDS - T0 )) s after sign-in"
fi

# --- The break ----------------------------------------------------------------------------
if [ "$BY" = server ]; then
    rt_command "@$C1 drop" "^rt-server: connection $C1: drop$" 5 \
        && pass "A24: the server ends connection $C1 (drop: no PDU)" || fail "A24: the server didn't drop connection $C1"
else
    # Not from the start of a line: another thread's may be half written.
    expect "A24: 'test: cut 1 TCP socket(s) to the server'" log_wait "test: cut 1 TCP socket\(s\) to the server$" $(( DROP_AFTER + 10 ))
fi
expect "A24: it tries to reconnect ('reconnecting: attempt 1 of 20')" log_wait "^reconnecting: attempt 1 of 20$" 30 "$LMARK"
if log_wait "^reconnected$" 30 "$LMARK"; then
    pass "A24: it reconnects by itself ('reconnected')"
else
    fail "A24: no reconnection ($(grep -aE 'reconnect|Connection failed' "$LOG" | tail -2 | tr '\n' ';'))"
fi
# activated: the connections the server activated since FROM, each once, in order.
activated() { srv | grep -aE "^rt-server: connection [0-9]+: activated$" | grep -oE "[0-9]+" | awk '!seen[$0]++'; }
# The new connection: the first one after C1 that the server activates (an attempt that
# ends before that is not it), from its "connection N: from" line on.
C2=
for _ in $(seq 75); do
    C2=$(activated | grep -vx "$C1" | head -1)
    [ -n "$C2" ] && break; sleep 0.2
done
if [ -n "$C2" ]; then
    FROM=$(( FROM + $(srv | grep -anE "^rt-server: connection $C2: from " | head -1 | cut -d: -f1) - 1 ))
    pass "A24: the new connection $C2 is signed in and activated"
    # FreeRDP's settings hold no password once a connection is up: it asked for the
    # credentials again, and got those the keyring holds for the session's length.
    expect "A24: signed in again with the credentials the keyring held for the session" has "with the credentials held for this session"
    expect "A24: and nobody was asked for them" not has "asking for the credentials, to sign in again"
else
    fail "A24: no new connection activated at the server ($(srv | grep -aE '^rt-server: connection [0-9]+: (from|ended)' | tail -2 | tr '\n' ';'))"
fi
expect "A24: the old connection $C1 ended" grep -aqE "^rt-server: connection $C1: ended " "$W/rt-server.log"
same_process "A24: the same session process all along"

# --- After the reconnect: all of it again, on the new connection ---------------------------
if [ -n "$C2" ]; then
    [ "$BREAK" = oldconn ] && C2=$C1
    echo "--- after the reconnect: connection $C2"
    LMARK=$(mark "$LOG")
    sound_plays "$C2" "A24 after"
    player_opens "A24 after" "$LMARK"
    srv_wait "^rt-server: connection $C2: clip client formats: " 10 || fail "A24 after: the clipboard channel didn't start on connection $C2"
    # Copied before the break, pasted there after it, nothing done here in between.
    clip_reaches "$C2" "$COPIED" "A24 after: the text copied here before the break" "$FROM"
    to_server "$C2" "after the reconnect, from here: Grüße $TAG" "A24 after"
    from_server "$C2" "after the reconnect, from there: naïve café 你好 $TAG" "A24 after"
    echo "seeded after the reconnect" > "$W/home/after-$TAG.txt"
    drive_listed "$C2" "after-$TAG.txt" "A24 after"
    # The control: the old connection's number takes no command, so it answered none of
    # the checks above.
    rt_command "@$C1 drive list home" "^rt-server: control: no signed-in connection $C1$" 5 \
        && pass "A24 (control): the old connection $C1 takes no command" || fail "A24 (control): the old connection $C1 still takes commands"
fi

# --- The end -------------------------------------------------------------------------------
FROM=$(grep -anE "^rt-server: connection $C1: from " "$W/rt-server.log" | head -1 | cut -d: -f1)
FROM=$(( ${FROM:-1} - 1 ))
echo "--- connections at the server: $(srv | grep -acE '^rt-server: connection [0-9]+: from '), activated: $(activated | paste -sd ' ')"
counted "A24: one reconnect: two connections activated at the server in all" 2 "$(activated | wc -l)"
same_process "A24: still one session process"
HELD=$(python3 "$ROOT/tests/smoke/held.py" 2> /dev/null)
swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
for _ in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
if kill -0 "$SPID" 2> /dev/null; then
    fail "A24: still running 10 s after closing the window"
else
    wait "$SPID"; rc=$?
    counted "A24: ended after closing the window (exit 0)" 0 "$rc"
fi
if [ -n "$HELD" ]; then
    counted "A24: while the session ran, the keyring held one set of credentials for it" 1 "$HELD"
    counted "A24: and none once it had ended" 0 "$(python3 "$ROOT/tests/smoke/held.py" 2> /dev/null)"
elif [ -n "${SMOKE_REQUIRE_GI:-}" ]; then
    fail "A24: what the keyring holds: Python's binding for it (gir1.2-secret-1) is missing, where SMOKE_REQUIRE_GI requires it"
else
    skip "A24: what the keyring holds for a running session, and after it (gir1.2-secret-1 is missing)"
fi
has "panicked" && fail "A24: a panic ($(grep -a -m1 panicked "$LOG"))" || pass "A24: no panic"
expect "A24: no 'Connection failed'" not has "Connection failed"
fi

# --- U30: a tab reconnects ------------------------------------------------------------------
# relay COMMAND ANSWER: a command for the relay, and its answer (grep -E) within 5 s.
relay() {
    local m
    m=$(mark "$W/relay.log")
    echo "$1" >&"$RELAY_IN"
    for _ in $(seq 25); do since "$W/relay.log" "$m" | grep -qxE -- "$2" && return 0; sleep 0.2; done
    return 1
}
# tab_shot NAME: a picture of the output, without the pointer.
tab_shot() { grim -t ppm "$W/U30-$1.ppm"; }
# same_as NAME OTHER X0 Y0 X1 Y1: not one pixel differs there.
same_as() { ! $PIX "$W/U30-$1.ppm" differs "$3" "$4" "$5" "$6" "$W/U30-$2.ppm" 0 1 > /dev/null; }
tab_ends() {
    smoke_term "^$BIN/rustytsc "
    smoke_term "^$BIN/rustytsc-session "
    relay_stop
}
u30() {
    local relay_port=$(( RT_PORT + 200 )) x y w h bx by bw bh nx0 ny0 nx1 ny1 t0 asked ok
    mkdir -p "$W/U30/config/freerdp/server" "$W/U30/data"
    cp "$W/rt.crt" "$W/U30/config/freerdp/server/127.0.0.1_$relay_port.pem"
    printf 'full address:s:127.0.0.1:%s\r\nusername:s:%s\r\nscreen mode id:i:1\r\n' "$relay_port" "$RT_USER" > "$W/U30/U30.rdp"
    LOG=$W/U30/app.log
    mkfifo "$W/relay-in"
    python3 "$ROOT/tests/smoke/ses-relay.py" "$relay_port" "$RT_PORT" < "$W/relay-in" > "$W/relay.log" 2>&1 &
    RELAY_PID=$!
    exec {RELAY_IN}> "$W/relay-in"
    rt_wait "$W/relay.log" "^listening$" 5 || { fail "U30: the relay didn't start: $(tail -1 "$W/relay.log")"; return 1; }
    local -x XDG_CONFIG_HOME="$W/U30/config" XDG_DATA_HOME="$W/U30/data" XDG_CACHE_HOME="$W/cache"
    timeout 20 "$BIN/rustytsc" --import="$W/U30/U30.rdp" < /dev/null > "$W/U30/import.log" 2>&1
    grep -aq "1 connection added." "$W/U30/import.log" || { fail "U30: the import: $(tail -1 "$W/U30/import.log")"; return 1; }
    FROM=$(mark "$W/rt-server.log")
    GDK_BACKEND=wayland setsid "$BIN/rustytsc" --new-instance --session-binary="$BIN/rustytsc-session" --session-output=inherit --manager \
        < /dev/null > "$LOG" 2>&1 {RELAY_IN}>&- &
    for _ in $(seq 75); do read -r x y w h <<< "$(manager_rect)"; [ -n "${h:-}" ] && break; sleep 0.2; done
    [ -n "${h:-}" ] || { fail "U30: the manager shows no window"; return 1; }
    sleep 1
    # The connection, as a double click in the list does: its first entry (as U14 in
    # display-smoke.sh). The session asks for the password in the tab.
    timeout 20 "$W/vp" 1600 1000 $(( x + 100 )) $(( y + 114 )) 272 2
    log_wait "session 1: asks for credentials \(an account\)" 20 || { fail "U30: no connection started from the list"; return 1; }
    sleep 0.5; type_text "$RT_PASSWORD"; key 28
    log_wait "session 1: connected" 30 || { fail "U30: no connection: $(tail -2 "$LOG" | tr '\n' ';')"; return 1; }
    asked=$(grep -ac "asks for credentials" "$LOG")
    # The pointer out of the picture: nothing of the tab's changes under it.
    timeout 20 "$W/vp" 1600 1000 $(( x + 100 )) $(( y + 400 )) 272 0
    # The desktop has the tab's size, and stands still.
    for _ in $(seq 20); do
        sleep 0.5
        tab_shot before
        read -r bx by bw bh <<< "$($GRID "$W/U30-before.ppm" find 0 0 1600 1000)"
        [ -n "${bh:-}" ] && srv_grep "(resized to|already|desktop=)[ ]?${bw}x$bh( |\$)" && break
        bh=
    done
    [ -n "${bh:-}" ] || { fail "U30: the tab doesn't show the server's desktop"; return 1; }
    pass "U30: the tab shows the server's ${bw}x$bh desktop"
    # Where the notice goes: the middle of the picture, half as wide and a third as high.
    nx0=$(( bx + bw / 4 )) nx1=$(( bx + bw * 3 / 4 )) ny0=$(( by + bh / 3 )) ny1=$(( by + bh * 2 / 3 ))
    # around NAME: the picture around that is the one from before.
    around() {
        same_as "$1" before "$bx" "$by" $(( bx + bw )) "$ny0" && same_as "$1" before "$bx" "$ny1" $(( bx + bw )) $(( by + bh )) \
            && same_as "$1" before "$bx" "$ny0" "$nx0" "$ny1" && same_as "$1" before "$nx1" "$ny0" $(( bx + bw )) "$ny1"
    }
    if [ "$BREAK" != nodrop ]; then
        relay cut "cut [1-9][0-9]*" && pass "U30: the connection cut, and the next ones refused" || fail "U30: the relay cut nothing: $(tail -1 "$W/relay.log")"
    fi
    t0=$SECONDS
    for n in 2 3; do
        if log_wait "^session 1: reconnecting \($n of 20\)$" 12; then
            sleep 0.5
            tab_shot "attempt$n"
            grep -aq "^session 1: reconnecting ($(( n + 1 )) of 20)$" "$LOG" && echo "  (a slow machine: attempt $(( n + 1 )) began before the picture)"
            ok=$($PIX "$W/U30-attempt$n.ppm" differs "$nx0" "$ny0" "$nx1" "$ny1" "$W/U30-before.ppm" 30 3000) \
                && pass "U30: attempt $n: the notice is over the picture ($ok)" || fail "U30: attempt $n: no notice over the picture ($ok)"
            around "attempt$n" && pass "U30: attempt $n: the last picture stays around it, pixel for pixel" || fail "U30: attempt $n: the picture changed around the notice"
        else
            fail "U30: no attempt $n ($(grep -a reconnect "$LOG" | tail -2 | tr '\n' ';'))"
        fi
    done
    if [ -e "$W/U30-attempt2.ppm" ] && [ -e "$W/U30-attempt3.ppm" ]; then
        ok=$($PIX "$W/U30-attempt3.ppm" differs "$nx0" "$ny0" "$nx1" "$ny1" "$W/U30-attempt2.ppm" 60 5) \
            && pass "U30: the attempt it shows counts up ($ok)" || fail "U30: the notice is the same at attempts 2 and 3 ($ok)"
    fi
    relay back back || fail "U30: the relay didn't listen again"
    log_wait "^reconnected$" 20 && pass "U30: connected again, $(( SECONDS - t0 )) s after the cut" || fail "U30: no reconnection"
    ok=
    for _ in $(seq 20); do sleep 0.5; tab_shot after; same_as after before "$bx" "$by" $(( bx + bw )) $(( by + bh )) && { ok=1; break; }; done
    [ -n "$ok" ] && pass "U30: the notice goes, and the picture is the one from before, pixel for pixel" || fail "U30: the picture isn't the one from before ($W/U30-after.ppm)"
    counted "U30: nobody was asked for a password again" "$asked" "$(grep -ac "asks for credentials" "$LOG")"
    has "with the credentials held for this session" && pass "U30: signed in again with the credentials held for the session" || fail "U30: no word on the credentials held"
    has panicked && fail "U30: a panic ($(grep -a -m1 panicked "$LOG"))"
    return 0
}
manager_rect() {
    swaymsg -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("name") == "rustytsc - Connection Manager":
        r = n["rect"]; print(r["x"], r["y"], r["width"], r["height"]); sys.exit(0)
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))'
}
# seen N TEXT SECS: the app's log has TEXT (a whole line, grep -E) N times within SECS.
seen() {
    local i
    for i in $(seq $(( $3 * 5 ))); do [ "$(grep -acxE -- "$2" "$LOG")" -ge "$1" ] && return 0; sleep 0.2; done
    return 1
}
u31() {
    local asked again i ok
    asked=$(grep -ac "asks for credentials" "$LOG")
    again=$(grep -acx "reconnected" "$LOG")
    restart() { rt_command "errinfo 1A" "errinfo 1A .*, close sent$" && seen "$1" "session 1: its computer restarts; waiting for it" 5; }
    tab_shot running
    restart 1 && pass "U31: 'Please wait' once the computer restarts" || { fail "U31: no wait: $(tail -2 "$LOG" | tr '\n' ';')"; return 1; }
    sleep 4; tab_shot down
    counted "U31: no connection while it still answers" 0 "$(grep -ac "the remote computer is back" "$LOG")"
    relay cut "cut [0-9]+" || fail "U31: the relay cut nothing"
    sleep 4; tab_shot back
    counted "U31: nor while it is gone" 0 "$(grep -ac "the remote computer is back" "$LOG")"
    relay back back || fail "U31: the relay didn't listen again"
    seen $(( again + 1 )) reconnected 15 && pass "U31: connected again once it is back" || fail "U31: not connected again"
    ok=
    for i in $(seq 20); do sleep 0.5; tab_shot over; same_as over running 0 0 1600 1000 && { ok=1; break; }; done
    [ -n "$ok" ] && pass "U31: the window goes, and the picture is the one from before" || fail "U31: the picture isn't the one from before ($W/U30-over.ppm)"
    # It never goes down: asked after a minute; Enter waits on.
    restart 2 || fail "U31: no second wait"
    sleep 50
    counted "U31: not asked before the minute is over" 0 "$(grep -ac "asks whether to wait on" "$LOG")"
    seen 1 "session 1: its computer isn't back; asks whether to wait on" 15 && pass "U31: asked after a minute" || fail "U31: not asked"
    sleep 1; tab_shot ask; key 28
    relay cut "cut [0-9]+"; sleep 4; relay back back
    seen $(( again + 2 )) reconnected 15 && pass "U31: waits on, and connects again" || fail "U31: not connected after waiting on"
    counted "U31: nobody was asked for a password" "$asked" "$(grep -ac "asks for credentials" "$LOG")"
    # It comes back while the question is open: nobody has to answer.
    sleep 1; tab_shot running
    restart 4 || fail "U31: no third wait"
    seen 2 "session 1: its computer isn't back; asks whether to wait on" 75 && pass "U31: asked again" || fail "U31: not asked again"
    sleep 1; tab_shot asked
    same_as asked running 0 0 1600 1000 && fail "U31: the question doesn't show"
    relay cut "cut [0-9]+"; sleep 4; relay back back
    seen $(( again + 3 )) reconnected 15 && pass "U31: back while it asks: connected again without an answer" || fail "U31: not connected while it asks"
    ok=
    for i in $(seq 20); do sleep 0.5; tab_shot over; same_as over running 0 0 1600 1000 && { ok=1; break; }; done
    [ -n "$ok" ] && pass "U31: and the question is gone" || fail "U31: the question stays ($W/U30-over.ppm)"
    # Escape is Cancel.
    sleep 1
    restart 6 || fail "U31: no fourth wait"
    sleep 1; key 1
    seen 1 "session 1: exited \(status 0\)" 8 && pass "U31: Cancel ends the session" || fail "U31: the session goes on after Cancel"
    counted "U31: and nothing is said of it" 0 "$(grep -ac "^error shown" "$LOG")"
    has panicked && fail "U31: a panic ($(grep -a -m1 panicked "$LOG"))"
    return 0
}
if want U30 || want U31; then
    # (U31 goes on in U30's tab.)
    u30 && { want U31 && u31; }
    tab_ends
fi

if [ "$KEEP" = --keep ]; then
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY, rt-server on $RT_HOST, logs in $W"
    kill "$WATCHDOG" 2> /dev/null
else
    stop
fi
[ $FAILED = 0 ] && echo "all passed (logs in $W)" || echo "some failed (logs in $W)"
exit $FAILED
