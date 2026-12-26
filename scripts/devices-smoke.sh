#!/usr/bin/env bash
# Smoke test for drives and location, without a remote computer: rustytsc-session against
# rt-server, our own test server on this machine (tests/smoke/rt-server.sh), whose devices
# module (tests/testserver/rt-devices.c) runs the drive channel (rdpdr: it logs each
# device the client announces, and writes, reads and lists files on a drive on command)
# and the location channel (it logs each position the client sends). The sessions run on
# a terminal of their own (tests/smoke/pty-run.py); they are checked from their log and
# the server's, and from the files on this side. These are the live cases
# (tests/live/cases.toml) it stands in for:
#   I1   all drives, mstsc style (drivestoredirect *;C:\;/tmp;/no/such/folder, as the
#        windowed-desktop session, but with no microphone and the sound off): the home
#        folder and removable media reach the server as drives, C:\ is skipped, never the
#        whole file system; a file the server writes onto the home drive shows in the
#        home folder, with what it wrote. The session's home is a throwaway folder (HOME),
#        never yours: the server writes only once its listing shows a file of this run's
#        there. On WSL the removable media are the Windows drives (/mnt/c...): the server
#        only counts those, never opens them;
#   I2   /tmp shared by path (the remote names it _tmp), the missing folder skipped, and
#        it connects; the server reads a file of this run's from the _tmp drive;
#   A10  the test-server-window file but for the microphone (--allow names clipboard and
#        drives, not the microphone): the drives reach the server, and the client loads
#        no printer service (its log only: a machine without printers, as this one and
#        CI, would announce none even if it loaded one);
#   A9   an untrusted file with nothing allowed: the trust summary lists what it asks for,
#        no drive registers, and no device reaches the server; the control is the drives
#        session above on the same server, where they do (it runs for A9 alone too);
#   L4   a fixed location (--location=48.8584,2.2945,35): the client says it sent the
#        position, and the server got those coordinates. Its controls: without
#        --location the server gets none; with a server that never says it is ready
#        (--location-no-ready) the client sends none and doesn't say it did;
#   L5   where this computer is, from the desktop's portal: a stand-in
#        (tests/smoke/fake-location-portal.py) that knows only places it is told, never
#        this computer's real one. The server gets the position, and the next as it
#        changes; an altitude nobody knows is 0; the portal's session is closed with
#        ours. Refused by the desktop, or with no bus at all, nothing is sent, the log
#        says why, and the session goes on.
# What stays live: Explorer's This PC (the drives' look and names on Windows), copying a
# file there by hand, removable media plugged in during a session, and Windows' own use of
# the position (GeoCoordinateWatcher, Maps), and the real portal and GeoClue.
#
# Usage: scripts/devices-smoke.sh [--keep]
#   CASES="I1 L4" runs only those (I1, I2, A10 and A9's control share one session). It
#   runs itself inside tests/smoke/headless-env.sh. Build first: scripts/cargo.sh build
#   -p rustytsc-session; rt-server builds itself (scripts/test-server.sh
#   --build-rt-server).
#   Logs in /tmp/rt-devices (SMOKE_DIR; under /tmp, so that I2's file is on the _tmp
#   drive), the server on 127.0.0.1:33896 (RT_PORT). Interrupted (INT, TERM, a hangup),
#   past 4 minutes, or ended early by an error, it stops the sessions, the server and
#   sway; killed outright (KILL), the server still ends a minute after the watchdog would
#   have fired.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# Inside the headless environment; --keep keeps it too (its bus, folders and sway).
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-devices}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
RT_PORT=${RT_PORT:-33896}
source "$ROOT/tests/smoke/rt-server.sh"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
skip() { echo "SKIP: $*"; }
# want ID...: one of the cases is to run (all of them without CASES).
want() {
    local id
    [ -z "${CASES:-}" ] && return 0
    for id in "$@"; do [[ " $CASES " == *" $id "* ]] && return 0; done
    return 1
}

[ -x "$BIN/rustytsc-session" ] || { echo "$BIN/rustytsc-session is missing: scripts/cargo.sh build -p rustytsc-session"; exit 2; }
for tool in swaymsg python3 openssl gcc stdbuf; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

# Only this run's sessions (see smoke_kill) and their terminals, the server and sway.
stop() {
    # Once, and whole: a signal (a second Ctrl+C, the watchdog) can't cut it short, and
    # the watchdog goes first, so it can't report a stop that a normal end is making.
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "^$BIN/rustytsc-session "
    smoke_kill TERM "tests/smoke/pty-run\.py "
    [ -n "${PLACES:-}" ] && kill "$PLACES" 2> /dev/null
    rt_stop_server
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the sessions, the server and sway"; stop; exit 130' INT TERM HUP
# Any other end too (an error under set -u, an early exit): nothing outlives the run.
trap stop EXIT

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
rt_build_server || exit 2
smoke_start_sway < /dev/null || { stop; exit 2; }
SECS=240
RT_LIFETIME=$(( SECS + 60 ))
[ "$KEEP" = --keep ] && RT_LIFETIME=3600
# --location: the server opens the location channel on every connection (L4 and its
# control without --location need it; the other sessions get it too).
rt_start_server --nla --location || { stop; exit 2; }
smoke_watchdog "$SECS"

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
# The server's lines since the case's session started.
srv() { since "$W/rt-server.log" "$SERVER_MARK"; }
count() { srv | grep -acE -- "$1"; }
srv_grep() { srv | grep -aqE -- "$1"; }
# srv_wait PATTERN [SECS]: the server logs a line matching it (10 s at most).
srv_wait() {
    local i
    for i in $(seq $(( ${2:-10} * 5 ))); do srv_grep "$1" && return 0; sleep 0.2; done
    return 1
}
has() { grep -aqF -- "$1" "$LOG"; }
has_re() { grep -aqE -- "$1" "$LOG"; }
wins() {
    swaymsg -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("app_id") == sys.argv[1]:
        print("%s|%s" % (n.get("name"), n.get("pid")))
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))' "$APP_ID"
}

# session ID RDP [VAR=VALUE...] [-- ARGS...]: a session on rt-server from that file, as
# the live test runner starts one (the file untrusted, --connect-untrusted, the account and
# password on descriptor 9), on a terminal of its own (pty-run.py, 90 s at most), with
# those variables in its environment. In the background: sets SPID, LOG ($W/ID.log) and
# SERVER_MARK.
session() {
    local id=$1 rdp=$2 vars=()
    shift 2
    while [ $# -gt 0 ] && [ "$1" != -- ]; do vars+=("$1"); shift; done
    [ "${1:-}" = -- ] && shift
    CASE=$id
    LOG=$W/$id.log
    SERVER_MARK=$(mark "$W/rt-server.log")
    env "${vars[@]}" python3 "$ROOT/tests/smoke/pty-run.py" "$LOG" 90 -- \
        "$BIN/rustytsc-session" "$rdp" --connect-untrusted --cert-fingerprint="$RT_FP" /w:1280 /h:800 \
        --credentials-fd=9 "$@" 9< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") < /dev/null &
    SPID=$!
}
stop_session() {
    smoke_kill TERM "^$BIN/rustytsc-session " && sleep 1
    smoke_kill KILL "^$BIN/rustytsc-session "
    wait "$SPID" 2> /dev/null
}
# signed_in: the session signs in (40 s at most), shows its window, and the server
# activates it.
signed_in() {
    if ! rt_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 40 || ! has "signed in to the remote computer"; then
        fail "$CASE: no sign-in"
        tail -5 "$LOG"
        stop_session
        return 1
    fi
    local i
    for i in $(seq 50); do [ "$(wins | wc -l)" = 1 ] && break; sleep 0.2; done
    [ "$(wins | wc -l)" = 1 ] || { fail "$CASE: no window"; stop_session; return 1; }
    srv_wait "^rt-server: connection [0-9]+: activated$" || { fail "$CASE: the server didn't activate the session"; stop_session; return 1; }
}
# end_session: close the window as its close button does; the session ends, exit 0. It
# came to the server once: a session that dropped and reconnected during its case fails.
end_session() {
    local i rc
    counted "$CASE: one connection to the server, no reconnect" 1 "$(count '^rt-server: connection [0-9]+: from ')"
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
    for i in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
    if kill -0 "$SPID" 2> /dev/null; then
        fail "$CASE: still running 10 s after closing the window"
        stop_session
        return 1
    fi
    wait "$SPID"; rc=$?
    [ "$rc" = 0 ] && pass "$CASE: ended after closing the window (exit 0)" || fail "$CASE: exit $rc after closing the window, not 0"
}
no_panic() { has "panicked" && fail "$CASE: a panic ($(grep -a -m1 panicked "$LOG"))" || pass "$CASE: no panic"; }
# drive LINE ANSWER: a drive command, and its last line (grep -E after "connection N: "),
# 10 s at most. Prints that line.
drive() {
    local m
    m=$(mark "$W/rt-server.log")
    rt_command "$1" "^rt-server: connection [0-9]+: ($2|drive busy|drive .*: (no such drive|no drives))" 10 || return 1
    since "$W/rt-server.log" "$m" | grep -aE "^rt-server: connection [0-9]+: ($2|drive busy|drive .*: (no such drive|no drives))" | head -1
}
# The drive names the server logged since the mark, one a line; drive_ids: "NAME ID".
drives() { srv | sed -n 's/^rt-server: connection [0-9]*: device drive \(.*\) (id [0-9]*)$/\1/p'; }
drive_ids() { srv | sed -n 's/^rt-server: connection [0-9]*: device drive \(.*\) (id \([0-9]*\))$/\1 \2/p'; }
# The removable media the client shares for DynamicDrives, by FreeRDP's rule (rdpdr_main.c
# isAutomountLocation and drive_register_drive_path): a mount point at most one folder
# below /run/user/UID/gvfs, /run/media/USER, /media/USER, /media or /mnt, named after its
# last folder, these characters made _: ':<>"/\| '.
removable() {
    python3 - "$(id -un)" <<'PY'
import os, sys
user = sys.argv[1]
bases = ["/run/user/%d/gvfs" % os.getuid(), "/run/media/" + user, "/media/" + user, "/media", "/mnt"]
names = set()
for line in open("/proc/mounts"):
    mp = line.split()[1].encode().decode("unicode_escape")
    for b in bases:
        if not mp.startswith(b):
            continue
        rest = mp[len(b):]
        if rest == "" or (rest[0] == "/" and ("/" not in rest[1:] or rest[1:].index("/") == len(rest) - 2)):
            names.add("".join("_" if c in ':<>"/\\| ' else c for c in mp.rstrip("/").rsplit("/", 1)[1]))
            break
for n in sorted(names):
    print(n)
PY
}

# --- I1, I2, A10 (and A9's control): all drives, mstsc style, on one session -------------
# The windowed-desktop session's drives and printers (A10's test-server-window session has
# the same), with no sound (audiomode 2: nothing of this run's may play on a desktop's sound
# server) and the microphone left out (theirs have audiocapturemode 1 and --allow naming
# it). Its home is a throwaway folder with one file in it.
DRIVES_DEVICES=
if want I1 I2 A10 A9; then
    mkdir -p "$W/home"
    SEEDED=seeded-$SMOKE_RUN.txt
    echo "seeded by devices-smoke" > "$W/home/$SEEDED"
    rt_rdp "$W/drives.rdp" "redirectclipboard:i:1" "redirectprinters:i:1" "audiomode:i:2" 'drivestoredirect:s:*;C:\;/tmp;/no/such/folder'
    session drives "$W/drives.rdp" HOME="$W/home" -- --allow=clipboard,drives
    if signed_in; then
        pass "drives: signed in (the missing folder didn't stop it)"
        # The home folder and /tmp come first; the removable media a moment later (FreeRDP
        # adds them one by one, announcing the whole list again each time): until the
        # server has them all, 10 s at most.
        want_list=$( { echo home; echo _tmp; removable; } | sort -u)
        for i in $(seq 50); do [ "$(drives | sort -u)" = "$want_list" ] && break; sleep 0.2; done
        echo "drives at the server: $(drives | sort -u | tr '\n' ' ')"
        DRIVES_DEVICES=$(count '^rt-server: connection [0-9]+: device ')
        expect "drives: the client joined rdpdr" srv_grep "^rt-server: connection [0-9]+: rdpdr: the client joined the channel$"
        expect "drives: the client answered the drive capability" srv_grep "^rt-server: connection [0-9]+: rdpdr capability drive version "
        if want I1; then
            expect "I1: 'drives: sharing your home folder, removable media'" has "drives: sharing your home folder, removable media"
            expect "I1: 'skipped C:\\ (a Windows drive)'" has 'skipped C:\ (a Windows drive)'
            expect "I1: 'registered [    drive] device #1:  home'" has "registered [    drive] device #1:  home"
            expect "I1: the server got the home drive" grep -qxF home <(drives)
            # Every drive is the home folder, /tmp (I2's) or a removable medium; each
            # removable medium is there (on WSL: C:, D:...). Never / (FreeRDP names it "_",
            # or "hotplug-all_..." for its own *), nor C:\ as a drive of its own.
            got_list=$(drives | sort -u)
            [ "$got_list" = "$want_list" ] && pass "I1: the server's drives are the home folder, _tmp and the removable media (${want_list//$'\n'/ })" \
                || fail "I1: the server's drives are '${got_list//$'\n'/ }', not '${want_list//$'\n'/ }'"
            # Announced again, a drive keeps its id: one id a name, one name an id.
            pairs=$(drive_ids | sort -u)
            [ -n "$pairs" ] || fail "I1: no drive with an id at the server"
            counted "I1: each drive one id, each id one drive ($(tr '\n' ' ' <<< "$pairs"))" "$(wc -l <<< "$pairs")/$(wc -l <<< "$pairs")" \
                "$(cut -d' ' -f1 <<< "$pairs" | sort -u | wc -l)/$(cut -d' ' -f2 <<< "$pairs" | sort -u | wc -l)"
            counted "I1: never the whole file system" 0 "$(drives | grep -acE '^(_|hotplug-all.*|C_*)$')"
            # The home drive is the throwaway home: its listing has the file seeded there,
            # named after this run (the control: it lists what is there). Only then does
            # the server write onto it: a home drive that is any other folder (yours, if
            # the client took the home folder from somewhere else than HOME) gets nothing.
            line=$(drive "drive list home" "drive list home /: ")
            expect "I1: the server lists the home drive ($line)" grep -qE ": [0-9]+ entries$" <<< "$line"
            if srv_grep "^rt-server: connection [0-9]+: drive entry home /: ${SEEDED//./\\.}$"; then
                pass "I1: the home drive is the throwaway home (its listing has $SEEDED)"
                TEXT="written by rt-server for devices-smoke $SMOKE_RUN"
                line=$(drive "drive write home /rt-devices-probe.txt $TEXT" "drive write home /rt-devices-probe.txt: ")
                counted "I1: the server wrote its file onto the home drive ($line)" "drive write home /rt-devices-probe.txt: ${#TEXT} bytes written" "$(sed 's/^rt-server: connection [0-9]*: //' <<< "$line")"
                expect "I1: the file shows in the home folder, exactly what the server wrote" cmp -s <(printf %s "$TEXT") "$W/home/rt-devices-probe.txt"
                line=$(drive "drive read home /rt-devices-probe.txt" "drive read home /rt-devices-probe.txt: ")
                expect "I1: the server reads it back ($line)" grep -qF ": ${#TEXT} bytes \"$TEXT\"" <<< "$line"
                # The control: into a folder that isn't there, the write fails and no file
                # appears (the check above can fail).
                line=$(drive "drive write home /no-such-folder/rt-devices-probe.txt $TEXT" "drive write home /no-such-folder/rt-devices-probe.txt: ")
                expect "I1 (control): a write into a missing folder fails ($line)" grep -qE ": failed \(open 0x[0-9A-F]+\)$" <<< "$line"
                counted "I1 (control): it left no file" 0 "$(find "$W/home" -name 'rt-devices-probe.txt' -path '*no-such-folder*' | wc -l)"
            else
                fail "I1: the home drive isn't the throwaway home (no $SEEDED in its listing): nothing written onto it"
            fi
            expect "I1: nothing written into your home folder" not test -e "$HOME/rt-devices-probe.txt"
        fi
        if want I2; then
            expect "I2: 'removable media, /tmp;'" has "removable media, /tmp;"
            expect "I2: '/no/such/folder (no such folder)'" has "/no/such/folder (no such folder)"
            expect "I2: '_tmp (type'" has "_tmp (type"
            expect "I2: the server got /tmp as _tmp" grep -qxF _tmp <(drives)
            # A file of this run's, read through the _tmp drive: the folder under /tmp.
            case "$W" in
                /tmp/?*)
                    REL=${W#/tmp}
                    TEXT2="read by rt-server from _tmp, devices-smoke $SMOKE_RUN"
                    printf '%s' "$TEXT2" > "$W/i2-probe.txt"
                    line=$(drive "drive read _tmp $REL/i2-probe.txt" "drive read _tmp $REL/i2-probe.txt: ")
                    expect "I2: the server reads this run's file from _tmp ($line)" grep -qF ": ${#TEXT2} bytes \"$TEXT2\"" <<< "$line"
                    line=$(drive "drive read _tmp $REL/no-such-file.txt" "drive read _tmp $REL/no-such-file.txt: ")
                    expect "I2 (control): a file that isn't there can't be read ($line)" grep -qE ": failed \(open 0x[0-9A-F]+\)$" <<< "$line"
                    ;;
                *) skip "I2: the server's read from _tmp (SMOKE_DIR $W isn't under /tmp)" ;;
            esac
        fi
        if want A10; then
            expect "A10: 'allowed from this file'" has "allowed from this file"
            expect "A10: 'Loading device service drive'" has "Loading device service drive"
            expect "A10: no printer service loaded" not has "Loading device service printer"
            expect "A10: the drives reached the server" grep -qxF home <(drives)
        fi
        end_session
    fi
    no_panic
fi

# --- A9: an untrusted file, nothing allowed ------------------------------------------------
# The client's log says no drive service loads; the server's that no device came. The
# control: the drives session above, where they do (same server, same channel).
if want A9; then
    rt_rdp "$W/untrusted.rdp" 'drivestoredirect:s:*' "redirectprinters:i:1" "redirectclipboard:i:1" "audiomode:i:2"
    session A9 "$W/untrusted.rdp"
    if signed_in; then
        expect "A9: 'Requests access to:'" has "Requests access to:"
        expect "A9: 'redirections from this file are off'" has "redirections from this file are off"
        expect "A9: no drive service loaded" not has "Loading device service drive"
        expect "A9: no 'registered [    drive]'" not has "registered [    drive]"
        # A client announces its drives as soon as the server says the user logged on,
        # right after the client's capabilities (I1: within a second): the capabilities,
        # or the channel not joined, then two seconds more.
        srv_wait "^rt-server: connection [0-9]+: rdpdr( capability general |: the client didn't join)" \
            || fail "A9: the server saw neither the rdpdr capabilities nor the channel left out"
        sleep 2
        counted "A9: no device at the server" 0 "$(count '^rt-server: connection [0-9]+: device ')"
        # Only worth something if devices do reach this server when allowed.
        if [ "${DRIVES_DEVICES:-0}" -gt 0 ]; then
            pass "A9 (control): $DRIVES_DEVICES device announces reached the same server in the drives session"
        else
            fail "A9 (control): no device reached the server in the drives session either: the check above proves nothing"
        fi
        end_session
    fi
    no_panic
fi

# --- L4: a fixed location -------------------------------------------------------------------
# The client sends its position once the server says it is ready, again 2 s later. The
# server's four-byte floats keep about six digits: within 0.0001 degree.
LAT=48.8584 LON=2.2945 ALT=35
near() {
    python3 -c 'import sys; a = list(map(float, sys.argv[1:])); sys.exit(0 if abs(a[0] - a[2]) < 1e-4 and abs(a[1] - a[3]) < 1e-4 else 1)' "$@"
}
position_ok() {
    local p
    p=$(srv | sed -n 's/^rt-server: connection [0-9]*: location: position \([-0-9.]*\) \([-0-9.]*\) altitude \([-0-9]*\) m$/\1 \2 \3/p' | head -1)
    [ -n "$p" ] || return 1
    set -- $p
    near "$1" "$2" "$LAT" "$LON" && [ "$3" = "$ALT" ]
}
# --- L5: where this computer is -------------------------------------------------------------
# last_position LAT LON ALT: the last position at the server is that.
last_position() {
    local p
    p=$(srv | sed -n 's/^rt-server: connection [0-9]*: location: position \([-0-9.]*\) \([-0-9.]*\) altitude \([-0-9]*\) m$/\1 \2 \3/p' | tail -1)
    [ -n "$p" ] || return 1
    set -- $p "$@"
    near "$1" "$2" "$4" "$5" && [ "$3" = "$6" ]
}
# soon SECS COMMAND...: it holds within SECS.
soon() {
    local i n=$(( $1 * 5 ))
    shift
    for i in $(seq "$n"); do "$@" && return 0; sleep 0.2; done
    return 1
}
place() { timeout 5 bash -c 'printf "%s\n" "$1" > "$2"' _ "$1" "$W/places"; }
if want L5; then
    rt_rdp "$W/whereabouts.rdp" "audiomode:i:2" "redirectlocation:i:1"
    mkfifo "$W/places"
    # Only on the run's own bus, where it takes the portal's name before anything asks for
    # the real one, which would know where this computer is.
    if [ -z "${RT_HEADLESS_BUS:-}" ]; then
        fail "L5: not on the headless environment's private bus: not touching the portal"
    else
        python3 "$ROOT/tests/smoke/fake-location-portal.py" "$W/places" > "$W/portal.log" 2>&1 &
        PLACES=$!
        rt_wait "$W/portal.log" "^ready$" 10 || { fail "L5: the stand-in portal didn't get the portal's name"; kill "$PLACES"; PLACES=; }
    fi
fi
if want L5 && [ -n "${PLACES:-}" ]; then
    place "at 48.8584 2.2945 34.6"
    session L5 "$W/whereabouts.rdp" -- --allow=location
    if signed_in; then
        expect "L5: the portal is asked, for changes of 10 m and 5 s at least" rt_wait "$W/portal.log" "^session .* distance=10 time=5$" 10
        expect "L5: the server got the position it told, the altitude in whole metres" soon 10 last_position 48.8584 2.2945 35
        # Past the second sending of the first one (2 s).
        sleep 2.5
        n=$(count 'location: position ')
        place "at -33.8568 151.2153"
        expect "L5: this computer moved: the server hears at once, and an unknown altitude is 0" soon 3 last_position -33.8568 151.2153 0
        counted "L5: one position more for one move" $(( n + 1 )) "$(count 'location: position ')"
        counted "L5: said once in the log" 1 "$(grep -ac "location: sent this computer's position" "$LOG")"
        expect "L5: no coordinates in the log" not has_re "48\.85|2\.294|33\.85|151\.2"
        end_session
        expect "L5: the portal's session went with ours" rt_wait "$W/portal.log" "^(close|gone) " 5
    fi
    no_panic

    place "answer 1"
    rt_wait "$W/portal.log" "^answers 1$" 5
    session L5-refused "$W/whereabouts.rdp" -- --allow=location
    if signed_in; then
        expect "L5-refused: the log says why" rt_wait "$LOG" "location: no position from this computer's location service: the desktop didn't allow it \(--location sets one\)" 10
        sleep 2.5
        counted "L5-refused: no position at the server" 0 "$(count 'location: position')"
        end_session
    fi
    no_panic

    session L5-no-bus "$W/whereabouts.rdp" DBUS_SESSION_BUS_ADDRESS="unix:path=$W/no-such-bus" -- --allow=location
    if signed_in; then
        expect "L5-no-bus: the log says there is no location service" rt_wait "$LOG" "location: no position from this computer's location service: " 10
        counted "L5-no-bus: no position at the server" 0 "$(count 'location: position')"
        end_session
    fi
    no_panic
    kill "$PLACES"; PLACES=
fi
if want L4; then
    rt_rdp "$W/location.rdp" "audiomode:i:2"
    session L4 "$W/location.rdp" -- --location="$LAT,$LON,$ALT"
    if signed_in; then
        expect "L4: the server opened the channel and said it is ready" srv_wait "^rt-server: connection [0-9]+: location: channel [0-9]+ made, Server Ready sent$"
        expect "L4: 'location: sent this computer's position'" rt_wait "$LOG" "location: sent this computer's position" 10
        expect "L4: the client said it is ready (version 2)" srv_wait "^rt-server: connection [0-9]+: location: client ready \(version 0x00020000, "
        expect "L4: the server got the position" srv_wait "^rt-server: connection [0-9]+: location: position " 5
        # The client says it is ready before its first position (crates/freerdp's location.rs
        # sends them in that order).
        ready_at=$(srv | grep -anE "^rt-server: connection [0-9]+: location: client ready " | head -1 | cut -d: -f1)
        pos_at=$(srv | grep -anE "^rt-server: connection [0-9]+: location: position " | head -1 | cut -d: -f1)
        [ -n "$ready_at" ] && [ -n "$pos_at" ] && [ "$ready_at" -lt "$pos_at" ] \
            && pass "L4: client ready first, then the position (lines $ready_at, $pos_at)" \
            || fail "L4: client ready (line ${ready_at:-none}) isn't before the first position (line ${pos_at:-none})"
        expect "L4: it is $LAT, $LON at $ALT m ($(srv | grep -a -m1 'location: position' | sed 's/.*position //'))" position_ok
        # Sent again 2 s later, the same.
        for i in $(seq 25); do [ "$(count '^rt-server: connection [0-9]+: location: position ')" -ge 2 ] && break; sleep 0.2; done
        counted "L4: two positions, as the client sends them" 2 "$(count '^rt-server: connection [0-9]+: location: position ')"
        line=$(rt_command location "^rt-server: connection [0-9]+: location: (last position|no position)" 5 && srv | grep -a 'location: \(last position\|no position\)' | tail -1)
        expect "L4: the server's command says the last position ($line)" grep -qE "last position .* altitude $ALT m$" <<< "$line"
        end_session
    fi
    no_panic

    # Without --location: the client doesn't take the channel; the server gets nothing.
    session L4-none "$W/location.rdp"
    if signed_in; then
        srv_wait "^rt-server: connection [0-9]+: location: channel [0-9]+ made, " \
            || fail "L4-none: the server didn't open the location channel"
        # The client sends at 0.2 s and 2 s: three to be sure.
        sleep 3
        counted "L4-none (control): no position at the server" 0 "$(count 'location: (client ready|position)')"
        expect "L4-none (control): the client says it sent nothing" not has "location: sent this computer's position"
        end_session
    fi
    no_panic

    # A server that never says it is ready: the client must not send (nor say it did).
    rt_stop_server
    for i in $(seq 50); do (exec 3<>"/dev/tcp/127.0.0.1/$RT_PORT") 2> /dev/null || break; sleep 0.2; done
    mv "$W/rt-server.log" "$W/rt-server-1.log"
    if rt_start_server --nla --location-no-ready; then
        session L4-no-ready "$W/location.rdp" -- --location="$LAT,$LON,$ALT"
        if signed_in; then
            expect "L4-no-ready: the server withheld Server Ready" srv_wait "^rt-server: connection [0-9]+: location: channel [0-9]+ made, Server Ready withheld "
            sleep 3
            counted "L4-no-ready (control): no position at the server" 0 "$(count 'location: (client ready|position)')"
            expect "L4-no-ready (control): the client doesn't say it sent one" not has "location: sent this computer's position"
            end_session
        fi
        no_panic
    else
        fail "L4-no-ready: rt-server didn't start again"
    fi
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
