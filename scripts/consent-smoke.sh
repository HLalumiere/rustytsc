#!/usr/bin/env bash
# Smoke test for what the app lets a file from elsewhere bring in, and for the keyring
# asked to unlock, without a remote computer: the app (rustytsc) and its sessions against
# FreeRDP's Sample server on this machine (tests/smoke/sample-server.sh). Each "home" is
# a settings and a data folder of its own, as two users' would be. The questions asked on
# a terminal are answered by tests/smoke/pty-run.py; the keyring's own prompt
# (gcr-prompter) is typed into with the virtual keyboard. It checks the app's log (its
# sessions' lines join it), what was asked on the terminal, sway's window tree and the
# keyring's state. These are the live cases (tests/live/cases.toml) it stands in for:
#   U25  an .rtd from someone else comes in restricted (review finding 7). A connection
#        with a drive and an accepted certificate (`rustytsc certificate fingerprints`,
#        a key only files the user wrote may set) is exported in home A, a directory
#        file with a password, recorded as A's own as an export is (A's saved-files).
#        Imported in A, it comes back whole: no question, the drive shared, and no
#        certificate question with no certificate in A's store (the file's fingerprint
#        holds), the session's log in the file the entry names (`rustytsc log file`,
#        trusted only too). Imported in another home, it asks: refused, the drive stays
#        off (certificate stored ahead, so it connects); allowed, the drive comes back;
#        with no certificate stored, the certificate is asked about even with everything
#        allowed (the fingerprint is dropped); the log file is never written. A copy of
#        A's export at another path is someone else's too, in A. Not checked here (the
#        directory crate's unit tests do, import.rs): the alternate address made the
#        address shown (both reach the same computer, so only the manager's tree and
#        details tell them apart), values with line breaks left out, the authentication
#        level clamped, the other trusted-only keys (proxy, TLS level), groups keeping
#        only the keys they set;
#   A29  saved credentials from a locked keyring, on rt-server without NLA (our own test
#        server, tests/smoke/rt-server.sh): saved only once the server says the user is
#        signed in (its logon notice; the control: a server sending none, and nothing is
#        saved); then locked through the Secret Service, the session's lookup brings up
#        the keyring's prompt; a wrong password is refused
#        there and nothing is read; the right one, and it signs in with them, asking
#        nothing; then /public asks again and leaves the keyring alone (A27), and
#        --forget removes them, a second saying none are left (A28); then on rt-server
#        with NLA and no logon notice: /prompt asks although the file names a user (A3),
#        the credentials are saved once the server took them (A25), and the next session
#        signs in with them, asking nothing (A26). The keyring prompt's Cancel isn't
#        tried: neither Esc nor the virtual pointer's click reached it here. Needs gcr-prompter (the keyring's prompter): skipped without
#        it, unless SMOKE_REQUIRE_PROMPTER is set (CI), where it fails. It touches only
#        headless-env.sh's throwaway keyring, and fails rather than lock another.
# Not covered here: the manager's import (☰ › Import Files…: its "Allow what these
# connections ask for?" dialog and its Cancel Import), and an export made by the manager
# itself (here the directory file with a password stands in for it: the same format, and
# the import reads it the same way): scripts/directory-smoke.sh has those.
#
# Usage: scripts/consent-smoke.sh [--keep]
#   CASES="U25" runs only those. It runs itself inside tests/smoke/headless-env.sh (a
#   private bus and a throwaway keyring: the directories' keys and the saved credentials
#   never reach yours). Build first: scripts/cargo.sh build -p rustytsc -p
#   rustytsc-session. Logs in /tmp/rt-consent (SMOKE_DIR), the Sample on 127.0.0.1:33907
#   (SAMPLE_PORT), rt-server on 33908 (RT_PORT). Interrupted (INT, TERM, a hangup), past 5 minutes, or ended early by an
#   error, it stops the app, the sessions, the server and sway; killed outright (KILL), the
#   server still ends a minute after the watchdog would have fired.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# Inside the headless environment; --keep keeps it too (its bus, folders and sway).
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-consent}
FAILED=0
SKIPPED=0
source "$ROOT/tests/smoke/headless-sway.sh"
SAMPLE_PORT=${SAMPLE_PORT:-33907}
source "$ROOT/tests/smoke/sample-server.sh"
RT_PORT=${RT_PORT:-33908}
source "$ROOT/tests/smoke/rt-server.sh"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
skip() { echo "SKIP: $*"; SKIPPED=$((SKIPPED + 1)); }
# run ID: the case is to run (all of them without CASES).
run() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }
for f in "$BIN/rustytsc" "$BIN/rustytsc-session"; do
    [ -x "$f" ] || { echo "$f is missing: scripts/cargo.sh build -p rustytsc -p rustytsc-session"; exit 2; }
done
for tool in swaymsg python3 openssl gcc sha256sum gdbus; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

# This run's apps and sessions (see smoke_kill), their terminals, the server and sway.
OURS="^($BIN/rustytsc|$BIN/rustytsc-session)( |$)"
stop() {
    # Once, and whole: a signal (a second Ctrl+C, the watchdog) can't cut it short, and
    # the watchdog goes first, so it can't report a stop that a normal end is making.
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "^$BIN/rustytsc( |$)"
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "$OURS"
    smoke_kill TERM "tests/smoke/pty-run\.py "
    smoke_stop_server
    rt_stop_server
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the app, the sessions, the server and sway"; stop; exit 130' INT TERM HUP
# Any other way out (set -u on an unset name, an exit of a helper) stops them too.
trap stop EXIT

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
smoke_build_helpers || exit 2
smoke_build_server || exit 2
if run A29; then rt_build_server || exit 2; fi
smoke_start_sway < /dev/null || { stop; exit 2; }
SECS=300
SAMPLE_LIFETIME=$(( SECS + 60 ))
RT_LIFETIME=$(( SECS + 60 ))
smoke_start_server || { stop; exit 2; }
smoke_watchdog "$SECS"

# --- Helpers -----------------------------------------------------------------------------

has() { grep -aqF -- "$1" "${2:-$LOG}" 2> /dev/null; }
# want WHAT TEXT [LOG]: the log has that text. never WHAT TEXT [LOG]: it hasn't.
want() { has "$2" "${3:-$LOG}" && pass "$1" || fail "$1 (no '$2' in ${3:-$LOG})"; }
never() { has "$2" "${3:-$LOG}" && fail "$1 ('$2' in ${3:-$LOG})" || pass "$1"; }
# wait_line TEXT SECS [LOG]: the log has that text (fixed, not a pattern).
wait_line() {
    local i
    for i in $(seq $(( $2 * 5 ))); do has "$1" "${3:-$LOG}" && return 0; sleep 0.2; done
    return 1
}
# settle: nothing of the last check left running (one that failed may leave some).
settle() {
    local i
    for i in $(seq 25); do [ -z "$(smoke_mine "$OURS")" ] && return 0; sleep 0.2; done
    echo "note: still running 5 s after a TERM, killed: $(for p in $(smoke_mine "$OURS"); do printf '%s (%s) ' "$p" "$(cut -c1-60 "/proc/$p/cmdline" 2> /dev/null | tr '\0' ' ')"; done)"
    smoke_kill KILL "$OURS"; sleep 0.5
}

# home NAME [CONFIG]: a home's folders, H_CONFIG and H_DATA (a data folder of its own,
# and the settings folder CONFIG names, else its own: two homes can share the settings).
home() {
    H_DATA=$W/$1/data
    H_CONFIG=${2:-$W/$1/config}
    mkdir -p "$H_DATA" "$H_CONFIG/rustytsc"
}
# in_home CMD...: a command with the home's folders.
in_home() { env XDG_CONFIG_HOME="$H_CONFIG" XDG_DATA_HOME="$H_DATA" GDK_BACKEND=wayland "$@"; }
# record FILE: the home's saved-files gets FILE, as rustytsc records a file it wrote (an
# export, a Save As): the SHA-256 of its bytes and its path (crates/launcher/src/store.rs).
record() {
    printf '%s\t%s\n' "$(sha256sum < "$1" | cut -d' ' -f1)" "$(realpath "$1")" >> "$H_CONFIG/rustytsc/saved-files"
}
# import_rtd FILE LOG [ANSWER]: --import of an exported directory, on a terminal of its own
# that, given ANSWER, answers "Allow it for them?". No password is asked: every home here
# shares the private bus's one keyring, and the import tries the keyring's slot first
# (dircli.rs, import_rtd), which opens A's directory file wherever it is copied.
import_rtd() {
    local a=()
    [ -n "${3:-}" ] && a+=(--answer "Allow it for them?" "$3")
    in_home python3 "$ROOT/tests/smoke/pty-run.py" "$2" 30 "${a[@]}" -- "$BIN/rustytsc" --import="$1"
}
# connect ENTRY LOG: the app connects that directory entry, the account on a pipe as the
# live test runner gives it; sets APP, the app's pid. (A plain command, not in_home: a
# function in the background is a shell of its own, and APP would be that shell.)
connect() {
    LOG=$2
    env XDG_CONFIG_HOME="$H_CONFIG" XDG_DATA_HOME="$H_DATA" GDK_BACKEND=wayland setsid "$BIN/rustytsc" --new-instance --session-binary="$BIN/rustytsc-session" --session-output=inherit \
        --connect="$1" --credentials-fd=3 3< <(printf '%s\n%s\n' "$SAMPLE_USER" "$SAMPLE_PASSWORD") >> "$LOG" 2>&1 < /dev/null &
    APP=$!
}
# end_app: the app and its session gone: TERM to each (a session outlives its app by
# design), and settle kills what stays.
end_app() {
    [ "$(cat "/proc/$APP/comm" 2> /dev/null)" = rustytsc ] || [ ! -e "/proc/$APP" ] \
        || fail "the app's pid $APP is $(cat "/proc/$APP/comm" 2> /dev/null), not rustytsc: it can't be stopped"
    kill "$APP" 2> /dev/null
    wait "$APP" 2> /dev/null
    smoke_kill TERM "^$BIN/rustytsc-session "
    settle
}
# windows_of APP_ID: how many windows that app has on the output.
windows_of() {
    swaymsg -t get_tree | python3 -c '
import json, sys
n = 0
def walk(t):
    global n
    if t.get("app_id") == sys.argv[1]:
        n += 1
    for c in t.get("nodes", []) + t.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin)); print(n)' "$1"
}
# prompt_height: the keyring prompt's height (it grows a line to say a password was wrong).
prompt_height() {
    swaymsg -t get_tree | python3 -c '
import json, sys
def walk(t):
    if t.get("app_id") == "gcr-prompter":
        print(t["rect"]["height"]); sys.exit()
    for c in t.get("nodes", []) + t.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin)); print(0)'
}
wait_window() {
    local i
    for i in $(seq $(( $2 * 5 ))); do [ "$(windows_of "$1")" -gt 0 ] && return 0; sleep 0.2; done
    return 1
}
wait_no_window() {
    local i
    for i in $(seq $(( $2 * 5 ))); do [ "$(windows_of "$1")" = 0 ] && return 0; sleep 0.2; done
    return 1
}

# --- U25: an .rtd from someone else ------------------------------------------------------

RTD_PASSWORD=smoke-u25-export
# Where U25's session log goes in A: `rustytsc log file`, a key only a file the user wrote
# may set. Elsewhere it is dropped, and the session's lines stay in the app's log.
U25_SESSION_LOG=$W/U25-session.log
# A connection made in home A, as its user wrote it: a drive, the server's certificate
# accepted and the session's log in a file of its own (keys only a file the user wrote
# may set).
u25_export() {
    local rc
    home A
    printf 'full address:s:%s\r\nusername:s:%s\r\ndrivestoredirect:s:work(/tmp)\r\nrustytsc certificate fingerprints:s:%s\r\nrustytsc log file:s:%s\r\n' \
        "$SAMPLE_HOST" "$SAMPLE_USER" "$SAMPLE_FP" "$U25_SESSION_LOG" > "$W/U25.rdp"
    # Saved by rustytsc in A (as Save As records it): imported whole, every key kept.
    # (Else the import would strip them, and the checks below would prove nothing.)
    record "$W/U25.rdp"
    in_home timeout 20 "$BIN/rustytsc" --import="$W/U25.rdp" < /dev/null > "$W/A/import-rdp.log" 2>&1; rc=$?
    [ $rc = 0 ] && has "1 connection added." "$W/A/import-rdp.log" || { fail "U25: A's connection wasn't imported (exit $rc, see $W/A/import-rdp.log)"; return 1; }
    has "asks for access to" "$W/A/import-rdp.log" && { fail "U25: A's own file was asked about (see $W/A/import-rdp.log)"; return 1; }
    # The export: the directory with a password (an export is one: Store::export writes
    # a directory file that only the password opens; this one has the keyring's slot too,
    # which the other homes, sharing this keyring, open it by), recorded in A as the manager records its
    # exports.
    in_home python3 "$ROOT/tests/smoke/pty-run.py" "$W/A/password.log" 30 --answer "Directory password" "$RTD_PASSWORD" \
        --answer "Again" "$RTD_PASSWORD" -- "$BIN/rustytsc" --directory-password; rc=$?
    [ $rc = 0 ] && has "The directory's password is set." "$W/A/password.log" || { fail "U25: A's directory got no password (exit $rc, see $W/A/password.log)"; return 1; }
    cp "$H_DATA/rustytsc/connections.rtd" "$W/U25.rtd" && record "$W/U25.rtd"
    pass "U25: home A's connection (a drive, the certificate accepted, a log file) exported with a password, recorded as A's own"
}

# u25_import WHAT FILE LOG [ANSWER]: an export imported in the current home.
u25_import() {
    local rc
    import_rtd "$2" "$3" "${4:-}"; rc=$?
    [ $rc = 0 ] && has "1 connection added." "$3" && pass "$1: imported (exit 0, 1 connection added)" \
        || fail "$1: the import (exit $rc, see $3)"
}

# connected LOG [SESSION_LOG]: the app says the session connected, and the session (in
# the app's log, or the log file its entry names) signed in; the drives are loaded by then.
connected() { wait_line "session 1: connected" 40 "$1" && wait_line "signed in to the remote computer" 20 "${2:-$1}"; }
# no_log_file WHERE: the export's log file stayed unwritten (its key was dropped).
no_log_file() {
    if [ -e "$U25_SESSION_LOG" ]; then
        # Moved to the home's folder, so the next home's check starts clean.
        mv "$U25_SESSION_LOG" "$W/$1/U25-session.log"
        fail "U25 in $1: the export's log file was written (now $W/$1/U25-session.log)"
    else
        pass "U25 in $1: the export's log file isn't used (the session's lines stay in the app's)"
    fi
}

case_U25() {
    u25_export || return
    # Home A, a data folder of its own: the export comes back whole. No certificate in
    # A's store: the file's accepted certificate alone lets it connect without asking.
    home A2 "$W/A/config"
    u25_import "U25 in A" "$W/U25.rtd" "$W/A2/import.log"
    never "U25 in A: its own export isn't asked about" "ask for access to" "$W/A2/import.log"
    connect U25 "$W/A2/app.log"
    if connected "$LOG" "$U25_SESSION_LOG"; then
        pass "U25 in A: connected, the session's log in the file the export names"
        want "U25 in A: the drive is shared" "drives: sharing work(/tmp)" "$U25_SESSION_LOG"
        want "U25 in A: FreeRDP loads it" "Loading device service drive [work]" "$U25_SESSION_LOG"
        never "U25 in A: no certificate question (the file's fingerprint holds)" "asks about a certificate"
    else
        fail "U25 in A: didn't connect, or not with its log file (see $LOG and $U25_SESSION_LOG)"
    fi
    end_app
    rm -f "$U25_SESSION_LOG"

    # Home B, someone else's: asked, refused. The certificate stored ahead, so it connects.
    home B
    smoke_trust_server "$H_CONFIG"
    u25_import "U25 in B" "$W/U25.rtd" "$W/B/import.log" n
    want "U25 in B: asked about the export's redirections" "ask for access to:" "$W/B/import.log"
    grep -a "ask for access to:" "$W/B/import.log" | grep -aq "Drives" \
        && pass "U25 in B: the drive is among them" || fail "U25 in B: the question doesn't name Drives"
    connect U25 "$W/B/app.log"
    if connected "$LOG"; then
        pass "U25 in B: connected (the certificate stored ahead)"
        never "U25 in B: no drive shared" "drives: sharing"
        never "U25 in B: FreeRDP loads no drive" "Loading device service drive [work]"
    else
        fail "U25 in B: didn't connect (see $LOG)"
    fi
    end_app
    no_log_file B

    # Home C, someone else's, allowed: the drive comes back (what B refused was the drive).
    home C
    smoke_trust_server "$H_CONFIG"
    u25_import "U25 in C" "$W/U25.rtd" "$W/C/import.log" y
    connect U25 "$W/C/app.log"
    if connected "$LOG"; then
        want "U25 in C: allowed, the drive is shared" "drives: sharing work(/tmp)"
        want "U25 in C: FreeRDP loads it" "Loading device service drive [work]"
    else
        fail "U25 in C: didn't connect (see $LOG)"
    fi
    end_app
    no_log_file C

    # Home D, someone else's, everything allowed, no certificate stored: the export's
    # accepted certificate is dropped all the same, so the session asks (A didn't).
    home D
    u25_import "U25 in D" "$W/U25.rtd" "$W/D/import.log" y
    connect U25 "$W/D/app.log"
    wait_line "session 1: asks about a certificate" 40 \
        && pass "U25 in D: the certificate is asked about (the export's fingerprint was dropped)" \
        || fail "U25 in D: no certificate question (see $LOG)"
    end_app

    # Back in A: a copy of its export at another path is someone else's (the record holds
    # for the file where it was written).
    cp "$W/U25.rtd" "$W/U25-copy.rtd"
    home A3 "$W/A/config"
    u25_import "U25 copy in A" "$W/U25-copy.rtd" "$W/A3/import.log" n
    want "U25 copy in A: a copy elsewhere is asked about" "ask for access to:" "$W/A3/import.log"
}

# --- A29: saved credentials from a locked keyring ----------------------------------------

# The keyring's prompter, which the private bus starts (gnome-keyring asks through it).
PROMPTER=org.gnome.keyring.SystemPrompter
KEYRING_PASSWORD=rustytsc-smoke   # headless-env.sh unlocks the throwaway keyring with it
SESSION_ID=io.github.hlalumiere.rustytsc

locked() {
    gdbus call --session --dest org.freedesktop.secrets --object-path /org/freedesktop/secrets/aliases/default \
        --method org.freedesktop.DBus.Properties.Get org.freedesktop.Secret.Collection Locked 2> /dev/null | grep -q true
}
lock() {
    gdbus call --session --dest org.freedesktop.secrets --object-path /org/freedesktop/secrets \
        --method org.freedesktop.Secret.Service.Lock "['/org/freedesktop/secrets/aliases/default']" > /dev/null 2>&1
    locked
}
# a29_session LOG: a session with no terminal and no credentials given: only the keyring
# can sign it in. Sets SPID.
a29_session() {
    LOG=$1
    setsid "$BIN/rustytsc-session" "/v:$RT_HOST" /w:800 /h:600 --cert-fingerprint="$RT_FP" > "$LOG" 2>&1 < /dev/null &
    SPID=$!
}
# prompt_rect: the keyring prompt's "FOCUSED X Y W H" (FOCUSED 1 or 0), nothing without it.
prompt_rect() {
    swaymsg -t get_tree | python3 -c '
import json, sys
def walk(t):
    if t.get("app_id") == "gcr-prompter":
        r = t["rect"]
        print(int(bool(t.get("focused"))), r["x"], r["y"], r["width"], r["height"]); sys.exit()
    for c in t.get("nodes", []) + t.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))'
}
# prompter_ready: the prompt focused, with a size, and drawn (the middle of its box more
# than one colour: its message and entry), within 10 s. Keys sent sooner would be lost.
prompter_ready() {
    local i f x y w h bg
    for i in $(seq 50); do
        swaymsg '[app_id="gcr-prompter"] focus' > /dev/null 2>&1
        read -r f x y w h < <(prompt_rect)
        if [ "${f:-0}" = 1 ] && [ "${w:-0}" -gt 3 ] && [ "${h:-0}" -gt 3 ] \
                && grim -t ppm -g "$x,$y ${w}x$h" "$W/prompt.ppm" 2> /dev/null; then
            bg=$(python3 "$ROOT/tests/smoke/pix.py" "$W/prompt.ppm" at $(( w / 4 )) $(( h / 4 )))
            # shellcheck disable=SC2086 # bg is "R G B"
            python3 "$ROOT/tests/smoke/pix.py" "$W/prompt.ppm" far $(( w / 4 )) $(( h / 4 )) $(( w * 3 / 4 )) $(( h * 3 / 4 )) \
                $bg 40 50 > /dev/null && return 0
        fi
        sleep 0.2
    done
    return 1
}
# grown H0: the prompt is higher than H0 (it grows a line to say a password was wrong),
# within 10 s; prints the height.
grown() {
    local i h
    for i in $(seq 50); do
        h=$(prompt_height)
        [ "$h" -gt "$1" ] && break
        sleep 0.2
    done
    echo "$h"
}
end_session() {
    kill "$SPID" 2> /dev/null
    wait "$SPID" 2> /dev/null
    settle
}

case_A29() {
    local pid h0 h1
    if ! [ -f "/usr/share/dbus-1/services/$PROMPTER.service" ] || ! gdbus call --session --dest org.freedesktop.secrets \
            --object-path /org/freedesktop/secrets --method org.freedesktop.DBus.Peer.Ping > /dev/null 2>&1; then
        if [ -n "${SMOKE_REQUIRE_PROMPTER:-}" ]; then
            fail "A29: no keyring or no keyring prompter ($PROMPTER), where SMOKE_REQUIRE_PROMPTER requires them"
        else
            skip "A29: no keyring or no keyring prompter ($PROMPTER: apt install gcr)"
        fi
        return
    fi
    # Only the throwaway keyring (headless-env.sh's, its control socket in its folder):
    # never lock yours, nor give your bus's services this desktop.
    case "${GNOME_KEYRING_CONTROL:-}" in
        "$RT_HEADLESS_DIR"/*) ;;
        *) fail "A29: the keyring isn't headless-env's throwaway one (GNOME_KEYRING_CONTROL=${GNOME_KEYRING_CONTROL:-unset}): not touching it"; return ;;
    esac
    # Saved as A25 saves them: typed at the session's prompt, "remember" answered yes. With
    # no NLA nothing checks the password before the session starts: it is saved only once
    # the server says the user is signed in. The control first: a server that never says.
    a29_save() {
        python3 "$ROOT/tests/smoke/pty-run.py" "$1" 60 --answer "Username for the remote computer" "$RT_USER" \
            --answer "Password:" "$RT_PASSWORD" --answer "Remember these credentials" y \
            -- "$BIN/rustytsc-session" "/v:$RT_HOST" /w:800 /h:600 /prompt --cert-fingerprint="$RT_FP" &
        pid=$!
    }
    rt_start_server --no-logon-info || { fail "A29: rt-server didn't start"; return; }
    a29_save "$W/A29-unconfirmed.log"
    if wait_line "signed in to the remote computer" 40 "$W/A29-unconfirmed.log"; then
        sleep 3
        never "A29 (control): no logon notice, without NLA: nothing saved" "keyring: saved the credentials" "$W/A29-unconfirmed.log"
    else
        fail "A29 (control): not signed in (see $W/A29-unconfirmed.log)"
    fi
    smoke_kill TERM "^$BIN/rustytsc-session "; wait "$pid" 2> /dev/null; settle
    rt_stop_server
    for i in $(seq 25); do (exec 3<>"/dev/tcp/127.0.0.1/$RT_PORT") 2> /dev/null || break; sleep 0.2; done
    rt_start_server || { fail "A29: rt-server didn't start again"; return; }
    a29_save "$W/A29-save.log"
    if wait_line "keyring: saved the credentials for the remote computer" 40 "$W/A29-save.log"; then
        pass "A29: the credentials are saved once the server says the user is signed in"
        grep -aq "^rt-server: connection [0-9]*: logon notice sent" "$W/rt-server.log" || fail "A29: rt-server didn't log its logon notice"
    else
        fail "A29: the credentials weren't saved (see $W/A29-save.log)"
    fi
    smoke_kill TERM "^$BIN/rustytsc-session "; wait "$pid" 2> /dev/null; settle
    # The prompter shows its window on this desktop (the bus starts its services with no
    # display: see headless-env.sh).
    dbus-update-activation-environment WAYLAND_DISPLAY="$WAYLAND_DISPLAY" GDK_BACKEND=wayland 2> /dev/null \
        || { fail "A29: couldn't give the bus's services this desktop"; return; }

    # Locked: the session's lookup brings up the keyring's prompt. A wrong password first
    # (the control: nothing is read from a keyring still locked), then the right one: it
    # signs in with the saved credentials, asking nothing.
    lock && pass "A29: the keyring is locked" || { fail "A29: the keyring didn't lock"; return; }
    a29_session "$W/A29.log"
    if ! wait_window gcr-prompter 20; then
        fail "A29: no prompt to unlock the keyring (see $LOG)"
        end_session
        return
    fi
    pass "A29: the session's lookup asks to unlock the keyring"
    prompter_ready || { fail "A29: the prompt wasn't focused and drawn within 10 s"; end_session; return; }
    shot "$W/A29-prompt.png"
    h0=$(prompt_height)
    type_text not-the-password
    key 28
    h1=$(grown "$h0")
    shot "$W/A29-wrong.png"
    [ "$h1" -gt "$h0" ] && pass "A29: a wrong password: the prompt stays and says so ($h0 to $h1 px high)" \
        || fail "A29: a wrong password: the prompt didn't say so ($h0 to $h1 px high; see $W/A29-wrong.png)"
    locked && pass "A29: a wrong password: the keyring stays locked" || fail "A29: a wrong password unlocked the keyring"
    never "A29: a wrong password: the saved credentials aren't read" "with the saved credentials"
    never "A29: a wrong password: not signed in" "signed in to the remote computer"
    prompter_ready || fail "A29: the prompt wasn't focused and drawn again within 10 s"
    type_text "$KEYRING_PASSWORD"
    key 28
    if wait_line "signed in to the remote computer" 30; then
        want "A29: unlocked, it signs in with the saved credentials" "with the saved credentials"
        [ "$(grep -ac '^keyring: ' "$LOG")" = 1 ] && pass "A29: one lookup, and no keyring error" \
            || fail "A29: keyring lines other than the sign-in: $(grep -a '^keyring: ' "$LOG" | tr '\n' '|')"
        locked && fail "A29: the keyring is still locked" || pass "A29: the keyring is unlocked"
        wait_no_window gcr-prompter 10 && pass "A29: the prompt is gone" || fail "A29: the prompt stayed"
    else
        fail "A29: not signed in after the unlock (see $LOG)"
    fi
    end_session

    # A27: /public asks for an account although one is saved, neither reads nor saves the
    # keyring, and doesn't offer to remember.
    python3 "$ROOT/tests/smoke/pty-run.py" "$W/A27.log" 60 --answer "Username for the remote computer" "$RT_USER" \
        --answer "Password:" "$RT_PASSWORD" --answer "Connect anyway?" y \
        -- "$BIN/rustytsc-session" "/v:$RT_HOST" /w:800 /h:600 /public --cert-fingerprint="$RT_FP" &
    pid=$!
    if wait_line "signed in to the remote computer" 40 "$W/A27.log"; then
        want "A27: /public asks for an account although one is saved" "Username for the remote computer" "$W/A27.log"
        want "A27: /public leaves the keyring alone" "keyring: not used (/public)" "$W/A27.log"
        never "A27: the saved credentials aren't read" "with the saved credentials" "$W/A27.log"
        never "A27: nothing offered to remember, nothing saved" "Remember these credentials" "$W/A27.log"
        never "A27: nothing saved" "keyring: saved" "$W/A27.log"
    else
        fail "A27: /public didn't sign in (see $W/A27.log)"
    fi
    smoke_kill TERM "^$BIN/rustytsc-session "; wait "$pid" 2> /dev/null; settle

    # A28: --forget removes them; a second finds none.
    "$BIN/rustytsc-session" --forget "/v:$RT_HOST" > "$W/A28.log" 2>&1 < /dev/null
    want "A28: --forget removes the saved credentials" "Removed the saved credentials for" "$W/A28.log"
    "$BIN/rustytsc-session" --forget "/v:$RT_HOST" > "$W/A28-again.log" 2>&1 < /dev/null
    want "A28: a second --forget finds none" "No credentials were saved for" "$W/A28-again.log"
    a25_nla
}
# a25_nla: with NLA the password is known to be right once the server took it, so the
# credentials are saved with no logon notice (the server sends none here, and without NLA
# the control above saved nothing). The file names another user: /prompt asks all the
# same (A3). The next session signs in with what was saved, asking nothing (A26).
a25_nla() {
    local pid
    rt_stop_server
    for _ in $(seq 25); do (exec 3<>"/dev/tcp/127.0.0.1/$RT_PORT") 2> /dev/null || break; sleep 0.2; done
    rt_start_server --nla --no-logon-info || { fail "A25: rt-server didn't start with NLA"; return; }
    printf 'full address:s:%s\r\nusername:s:someone-else\r\n' "$RT_HOST" > "$W/A25.rdp"
    python3 "$ROOT/tests/smoke/pty-run.py" "$W/A25.log" 60 --answer "Username for the remote computer [someone-else]" "$RT_USER" \
        --answer "Password:" "$RT_PASSWORD" --answer "Remember these credentials" y \
        -- "$BIN/rustytsc-session" "$W/A25.rdp" --trust-file /w:800 /h:600 /prompt --cert-fingerprint="$RT_FP" &
    pid=$!
    if wait_line "keyring: saved the credentials for the remote computer" 40 "$W/A25.log"; then
        want "A3: /prompt asks although the file names a user" "Username for the remote computer [someone-else]" "$W/A25.log"
        pass "A25: with NLA the credentials are saved without a logon notice"
        never "A25: rt-server sent no logon notice" "logon notice sent" "$W/rt-server.log"
    else
        fail "A25: with NLA the credentials weren't saved (see $W/A25.log)"
    fi
    smoke_kill TERM "^$BIN/rustytsc-session "; wait "$pid" 2> /dev/null; settle
    a29_session "$W/A26.log"
    if wait_line "signed in to the remote computer" 30; then
        want "A26: the next session signs in with the saved credentials" "with the saved credentials"
        never "A26: asking nothing" "Password:"
    else
        fail "A26: not signed in with the saved credentials (see $W/A26.log)"
    fi
    end_session
    "$BIN/rustytsc-session" --forget "/v:$RT_HOST" > /dev/null 2>&1 < /dev/null
}

for c in U25 A29; do
    run "$c" && "case_$c"
done

if [ "$KEEP" = --keep ]; then
    # Left running on purpose: not stopped at the exit.
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY, the Sample on $SAMPLE_HOST, rt-server on $RT_HOST, logs in $W"
    kill "$WATCHDOG" 2> /dev/null
else
    stop
fi
if [ $FAILED = 0 ]; then
    [ $SKIPPED = 0 ] && echo "all passed (logs in $W)" || echo "all passed, $SKIPPED skipped (logs in $W)"
else
    echo "some failed (logs in $W)"
fi
exit $FAILED
