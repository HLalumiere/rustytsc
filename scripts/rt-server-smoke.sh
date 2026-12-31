#!/usr/bin/env bash
# Smoke test for signing in and for the server's end of a session, without a remote
# computer: rustytsc-session against rt-server, our own test server on this machine
# (tests/smoke/rt-server.sh), which checks the password (NLA), can offer restricted admin
# and Remote Credential Guard, and ends sessions on command. The session runs on a
# terminal of its own (tests/smoke/pty-run.py), which answers its questions; it is checked
# from its log, what it wrote on the terminal, the server's log and sway's window tree.
# These are the live cases (tests/live/cases.toml) it stands in for:
#   A2   a wrong password, then the right one at the prompt: it says why and signs in;
#        three wrong ones: it gives up (ERRCONNECT_LOGON_FAILURE, exit 1);
#   A6   /admin: the server is asked for the console session (and not without it);
#   A7   /restrictedAdmin: signs in with no password sent to the server; refused, exit 1;
#   A8   /remoteGuard: asked for, never asks for or sends a password, and gives up here
#        (no Kerberos); refused by the server, exit 1. Both run with no credentials given
#        (no descriptor 9) and no answers, so a single request for them shows on the
#        terminal;
#   A14  the server logs the session off: "logged off", exit 0; disconnects it:
#        "disconnected", exit 0; ends it with an error: "Connection failed", exit 1; shuts
#        down or restarts: said so, exit 0.
#   N    a computer that can't reach its domain (tests/smoke/no-logon-servers.py, in front
#        of rt-server): the user is asked, and on a yes the same credentials go without NLA,
#        asked for once; on a no nothing does, exit 0 (N5); not asked where its certificate
#        isn't checked (N2), and no use where it insists on NLA (N3): said so, exit 1.
#        N4: it restarts under a session, which waits for it and signs in again; N6: or is
#        refused then, once.
#   T    through an SSH tunnel (tests/smoke/fake-ssh.py stands in for ssh) to a computer whose
#        name only the SSH computer knows: signed in; the tunnel breaks, and is made again
#        with the session; the server sends it on to another computer, which the same ssh
#        leads to. T2: ssh's password asked for; T3: a certificate accepted for good is kept
#        apart from the ones for computers here; K: Kerberos goes through it, to the server
#        that the realm's name leads to, that DNS names there, or that the file does; without
#        one the sign-in goes on without Kerberos; T4: a port nobody listens on, and T5: ssh
#        turned down, are said in a sentence, exit 1.
# A Remote Guard sign-in and a real console session need Windows (Kerberos, a console):
# the live cases still run there.
#
# Usage: scripts/rt-server-smoke.sh [--keep]
#   CASES="A2 A14" runs only those. It runs itself inside tests/smoke/headless-env.sh (a
#   throwaway keyring: the session's "remember these credentials?" never reaches yours).
#   Build first: scripts/cargo.sh build -p rustytsc-session; rt-server builds itself
#   (scripts/test-server.sh --build-rt-server). Logs in /tmp/rt-rtserver (SMOKE_DIR), the
#   server on 127.0.0.1:33892 (RT_PORT). Interrupted (INT, TERM, a hangup), past 6
#   minutes, or ended early by an error, it stops the sessions, the server and sway; killed
#   outright (KILL), the server still ends a minute after the watchdog would have fired.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# Inside the headless environment; --keep keeps it too (its bus, folders and sway).
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-rtserver}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
RT_PORT=${RT_PORT:-33892}
FRONT_PORT=${FRONT_PORT:-33913}
source "$ROOT/tests/smoke/rt-server.sh"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
# want ID: the case is to run (all of them without CASES).
want() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }

[ -x "$BIN/rustytsc-session" ] || { echo "$BIN/rustytsc-session is missing: scripts/cargo.sh build -p rustytsc-session"; exit 2; }
for tool in swaymsg python3 openssl gcc stdbuf; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

# Only this run's sessions (see smoke_kill) and their terminals, the server and sway.
# Once: the signal traps run it, then the exit trap again.
stop() {
    # Once, and whole: a signal (a second Ctrl+C, the watchdog) can't cut it short, and
    # the watchdog goes first, so it can't report a stop that a normal end is making.
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "^$BIN/rustytsc-session "
    smoke_kill TERM "tests/smoke/pty-run\.py "
    [ -n "${FRONT:-}" ] && kill "$FRONT" 2> /dev/null
    [ -n "${FAKE_KDC:-}" ] && kill "$FAKE_KDC" 2> /dev/null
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
# The watchdog's time, and the server's: a minute more, as its own end if the run is
# killed with no cleanup.
SECS=360
RT_LIFETIME=$(( SECS + 60 ))
# Kept (--keep), an hour.
[ "$KEEP" = --keep ] && RT_LIFETIME=3600
# NLA (the password checked), restricted admin offered, Remote Guard not.
rt_start_server --nla --restricted-admin || { stop; exit 2; }
smoke_watchdog "$SECS"
rt_rdp "$W/rt.rdp"

# --- Helpers -----------------------------------------------------------------------------

# expect WHAT COMMAND...: pass when the command succeeds. not COMMAND...: it fails.
expect() {
    local what=$1
    shift
    if "$@"; then pass "$what"; else fail "$what"; fi
}
not() { ! "$@"; }
# counted WHAT N GOT: pass when GOT (a count) is N.
counted() { [ "$3" = "$2" ] && pass "$1" || fail "$1 ($3, not $2)"; }

# Since a mark: the lines of a log after it.
mark() { wc -l < "$1"; }
since() { tail -n +"$(( $2 + 1 ))" "$1"; }
# The server's lines since the case's session started.
srv() { since "$W/rt-server.log" "$SERVER_MARK"; }
# count PATTERN: how many of them match (grep -E). srv_grep PATTERN: one does.
count() { srv | grep -acE -- "$1"; }
srv_grep() { srv | grep -aqE -- "$1"; }
# first_not_signed_in: the first connection since the mark ended without signing in.
first_not_signed_in() {
    local n
    n=$(srv | grep -aoE '^rt-server: connection [0-9]+: from ' | head -1 | grep -oE '[0-9]+')
    [ -n "$n" ] && srv_grep "^rt-server: connection $n: ended \(signed in: no\)$"
}
# The session's windows, "NAME|PID", one a line.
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
# The session's log (with its terminal's lines, "tty: ...").
has() { grep -aqF -- "$1" "$LOG"; }
has_re() { grep -aqE -- "$1" "$LOG"; }
# tty_count LINE: how many times the session wrote that line on its terminal.
tty_count() { grep -acxF -- "tty: $1" "$LOG"; }
# asked_count PROMPT: how many times it asked that.
asked_count() { grep -acF -- "tty: $1" "$LOG"; }

# session ID PASSWORD [--answer PROMPT REPLY]... [-- ARGS...]: a session on rt-server, on
# a terminal of its own that answers its questions (pty-run.py, 90 s at most), with the
# account and PASSWORD on descriptor 9 as the live test runner gives them (the first try
# only). PASSWORD --no-credentials: none, and no descriptor 9 at all, so that even a first
# request for them reaches the terminal (descriptor 9 would answer it unseen). In the
# background: sets SPID, LOG ($W/ID.log) and SERVER_MARK.
session() {
    local id=$1 pw=$2 ans=() cmd
    shift 2
    while [ "${1:-}" = --answer ]; do ans+=("$1" "$2" "$3"); shift 3; done
    [ "${1:-}" = -- ] && shift
    CASE=$id
    LOG=$W/$id.log
    SERVER_MARK=$(mark "$W/rt-server.log")
    cmd=(python3 "$ROOT/tests/smoke/pty-run.py" "$LOG" 90 "${ans[@]}" --
        "$BIN/rustytsc-session" "$W/rt.rdp" --trust-file --cert-fingerprint="$RT_FP" /w:1600 /h:900)
    if [ "$pw" = --no-credentials ]; then
        "${cmd[@]}" "$@" 9<&- < /dev/null &
    else
        "${cmd[@]}" --credentials-fd=9 "$@" 9< <(printf '%s\n%s\n' "$RT_USER" "$pw") < /dev/null &
    fi
    SPID=$!
}
# stop_session: a session that went wrong is stopped before the next one.
stop_session() {
    smoke_kill TERM "^$BIN/rustytsc-session " && sleep 1
    smoke_kill KILL "^$BIN/rustytsc-session "
    wait "$SPID" 2> /dev/null
}
# signed_in: the session signs in (40 s at most) and shows its window.
signed_in() {
    if ! rt_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 40 || ! has "signed in to the remote computer"; then
        fail "$CASE: no sign-in"
        tail -5 "$LOG"
        stop_session
        return 1
    fi
    local i
    for i in $(seq 50); do [ "$(wins | wc -l)" = 1 ] && return 0; sleep 0.2; done
    fail "$CASE: no window"
    stop_session
    return 1
}
# gone STATUS HOW [SECS]: the session ends within SECS (10), with that status.
gone() {
    local i rc
    for i in $(seq $(( ${3:-10} * 5 ))); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
    if kill -0 "$SPID" 2> /dev/null; then
        fail "$CASE: still running ${3:-10} s after $2"
        stop_session
        return 1
    fi
    wait "$SPID"; rc=$?
    [ "$rc" = "$1" ] && pass "$CASE: ended after $2 (exit $rc)" || fail "$CASE: exit $rc after $2, not $1"
}
# end_session: close the window as its close button does; the session ends, exit 0.
end_session() {
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
    gone 0 "closing the window"
}
no_panic() { has "panicked" && fail "$CASE: a panic ($(grep -a -m1 panicked "$LOG"))" || pass "$CASE: no panic"; }
# refusals: how many passwords the server's NLA refused since the mark. A wrong password
# fails NTLM's integrity check (the MIC, keyed by the password); not "client authentication
# failure", which FreeRDP logs for any NLA that doesn't finish, a hang-up too.
refusals() { count '\[credssp_auth_authenticate\]: AcceptSecurityContext status SEC_E_MESSAGE_ALTERED '; }
# logon_failures: how many times the session was told the sign-in failed.
logon_failures() { grep -acF -- "[nla_recv_pdu]: ERRCONNECT_LOGON_FAILURE [0x00020014]" "$LOG"; }

# The controls for A6 and A7: the server's post-connect line for a plain sign-in (no
# /admin, no /restrictedAdmin): A2's, or, when A2 isn't run, one of its own (ID-control).
CONTROL_POST=
control_post() {
    [ -n "$CONTROL_POST" ] && return 0
    session "$1-control" "$RT_PASSWORD"
    if signed_in; then
        CONTROL_POST=$(srv | grep -a "^rt-server: connection [0-9]*: post-connect ")
        end_session
    fi
    no_panic
}
control_has() { grep -qE -- "$1" <<< "$CONTROL_POST"; }
# cancelled_since MARK COMMAND: rt-server cancelled that command, queued but not taken.
cancelled_since() { since "$W/rt-server.log" "$1" | grep -aqxF "rt-server: control: cancelled \"$2\""; }

# The server knows the account by its NT hash (MD4, from OpenSSL's legacy provider): if
# it couldn't make it, no password would ever pass, and A2's refusals would mean nothing.
grep -qx "$RT_USER:::95dda580abd0671d8a8762e77a41b8eb:::" "$W/rt.crt.sam" \
    && pass "rt-server: the account's NT hash is test-server's" || fail "rt-server: the SAM file is '$(cat "$W/rt.crt.sam" 2>&1)'"

U='Username for the remote computer'
P='Password:'
R='Remember these credentials'

# --- A2: a wrong password, then the right one; three wrong ones ---------------------------
# The first password (wrong) comes on descriptor 9, as the runner's wrong-first; the
# session then asks on its terminal, saying why, and the answer there signs in. The
# server checks the password: exactly one refusal, then a sign-in as the account.
if want A2; then
    session A2 test-server-wrong --answer "$U" '' --answer "$P" "$RT_PASSWORD" --answer "$R" n
    if signed_in; then
        pass "A2: signed in after a wrong password"
        counted "A2: the second prompt says the credentials weren't accepted" 1 "$(tty_count "The credentials were not accepted. Try again.")"
        counted "A2: asked for the password once" 1 "$(asked_count "$P")"
        expect "A2: the right password typed there" has "tty: $P [typed \"$RT_PASSWORD\"]"
        counted "A2: the session was told the sign-in failed once" 1 "$(logon_failures)"
        counted "A2: the server refused one password" 1 "$(refusals)"
        counted "A2: two connections at the server" 2 "$(count '^rt-server: connection [0-9]+: from 127\.0\.0\.1 \(nla=on ')"
        expect "A2: the first connection didn't sign in" first_not_signed_in
        expect "A2: the server signed in $RT_USER by NLA, the password delegated" \
            srv_grep "^rt-server: connection [0-9]+: logon nla=yes user=\"$RT_USER\" domain=\"[^\"]*\" password=delegated$"
        CONTROL_POST=$(srv | grep -a "^rt-server: connection [0-9]*: post-connect ")
        end_session
    fi
    no_panic

    # Three wrong: the runner's, then two at the prompt; no fourth try.
    session A2b test-server-wrong --answer "$U" '' --answer "$P" wrong-2 --answer "$R" n --answer "$U" '' --answer "$P" wrong-3 --answer "$R" n
    rt_wait "$LOG" "^Connection failed|signed in to the remote computer|panicked" 40
    gone 1 "three wrong passwords"
    expect "A2b: 'Connection failed: ERRCONNECT_LOGON_FAILURE'" has "Connection failed: ERRCONNECT_LOGON_FAILURE (0x00020014)"
    counted "A2b: said each time the credentials weren't accepted" 2 "$(tty_count "The credentials were not accepted. Try again.")"
    counted "A2b: asked for the password twice, not a third time" 2 "$(asked_count "$P")"
    expect "A2b: never signed in" not has "signed in to the remote computer"
    counted "A2b: three tries at the server" 3 "$(count '^rt-server: connection [0-9]+: from ')"
    counted "A2b: told three times the sign-in failed" 3 "$(logon_failures)"
    counted "A2b: three refusals at the server" 3 "$(refusals)"
    counted "A2b: no logon at the server" 0 "$(count ': logon ')"
    no_panic
fi

# --- A6: /admin asks for the console session ------------------------------------------
# The client says so in its cluster data (REDIRECTED_SESSIONID_FIELD_VALID), which the
# server reads as ConsoleSession: rt-server logs it at post-connect. (That the switch and
# the file's "administrative session" set it: the session's unit test
# sign_in_switches_reach_freerdp.) The control: without /admin, no console session.
if want A6; then
    control_post A6
    expect "A6 (control): without /admin the server isn't asked for the console" control_has "^rt-server: connection [0-9]+: post-connect console=no "
    session A6 "$RT_PASSWORD" -- /admin
    if signed_in; then
        expect "A6: the server is asked for the console session" srv_grep "^rt-server: connection [0-9]+: post-connect console=yes session-id=0 "
        end_session
    fi
    no_panic
fi

# --- A7: /restrictedAdmin --------------------------------------------------------------
# Offered: it signs in, and no password reaches the server, neither in NLA's credentials
# (the logon line) nor in the Client Info PDU (post-connect; the control: a plain sign-in,
# where one does, so the probe tells them apart). Refused (the server stops offering it):
# it fails, exit 1, with no fallback to a normal sign-in. That needs the server NLA-only
# (no TLS without NLA to fall back to), as it is here.
if want A7; then
    control_post A7
    expect "A7 (control): without /restrictedAdmin the Client Info PDU has the password, to sign in with at once" control_has "^rt-server: connection [0-9]+: post-connect .* autologon=yes password=present$"
    session A7 "$RT_PASSWORD" -- /restrictedAdmin
    if signed_in; then
        expect "A7: the server offers restricted admin" srv_grep "^rt-server: connection [0-9]+: from 127\.0\.0\.1 \(nla=on restricted-admin=on "
        expect "A7: the client requires it" srv_grep "\[INFO\]\[com\.freerdp\.core\.nego\] .*RDP_NEG_REQ::flags RESTRICTED_ADMIN_MODE_REQUIRED$"
        expect "A7: signed in by NLA, no account or password delegated" srv_grep '^rt-server: connection [0-9]+: logon nla=yes user="" domain="" password=none$'
        expect "A7: no password in the Client Info PDU either" srv_grep "^rt-server: connection [0-9]+: post-connect .* autologon=no password=none$"
        counted "A7: no password anywhere at the server" 0 "$(count 'password=(delegated|present)')"
        end_session
    fi
    no_panic

    if rt_command "set restricted-admin off" "^rt-server: control: restricted-admin is off$"; then
        session A7b "$RT_PASSWORD" -- /restrictedAdmin
        rt_wait "$LOG" "^Connection failed|signed in to the remote computer|panicked" 40
        gone 1 "the server's refusal"
        expect "A7b: the server didn't offer it" srv_grep "^rt-server: connection [0-9]+: from 127\.0\.0\.1 \(nla=on restricted-admin=off "
        expect "A7b: the server refused the request" srv_grep "RDP_NEG_REQ::flags RESTRICTED_ADMIN_MODE_REQUIRED but disabled$"
        expect "A7b: 'Connection failed: ERRCONNECT_CONNECT_TRANSPORT_FAILED'" has "Connection failed: ERRCONNECT_CONNECT_TRANSPORT_FAILED (0x0002000D)"
        counted "A7b: no fallback sign-in at the server" 0 "$(count ': logon ')"
        expect "A7b: never signed in" not has "signed in to the remote computer"
        no_panic
        rt_command "set restricted-admin on" "^rt-server: control: restricted-admin is on$" || fail "A7b: restricted admin not offered again"
    else
        fail "A7b: rt-server didn't stop offering restricted admin"
    fi
fi

# --- A8: /remoteGuard ------------------------------------------------------------------
# Offered: the client asks for it, then can't sign in here: Remote Guard needs a Kerberos
# ticket, FreeRDP falls back to NTLM with no password and refuses on its own side
# (SEC_E_NO_CREDENTIALS). As recorded: two tries (FreeRDP reconnects once after a
# transport failure), "Connection failed: ERRCONNECT_CONNECT_TRANSPORT_FAILED", exit 1. It
# never asks for a password and none reaches the server: it is given none (no descriptor
# 9, whose credentials would answer a first request unseen) and no answers, so any request
# shows on the terminal. Refused by the server: it fails, exit 1. NLA-only, as A7b.
if want A8; then
    if rt_command "set remote-guard on" "^rt-server: control: remote-guard is on$"; then
        session A8 --no-credentials -- /remoteGuard
        rt_wait "$LOG" "^Connection failed|signed in to the remote computer|panicked" 40
        gone 1 "a Remote Guard sign-in without Kerberos"
        expect "A8: the server offers Remote Guard" srv_grep "^rt-server: connection [0-9]+: from 127\.0\.0\.1 \(nla=on restricted-admin=on remote-guard=on\)$"
        expect "A8: the client requires it" srv_grep "\[INFO\]\[com\.freerdp\.core\.nego\] .*RDP_NEG_REQ::flags REDIRECTED_AUTHENTICATION_MODE_REQUIRED$"
        counted "A8: the server neither refused nor ignored it" 0 "$(count 'REDIRECTED_AUTHENTICATION_MODE_REQUIRED (but disabled|ignored)')"
        counted "A8: two tries, as recorded" 2 "$(count '^rt-server: connection [0-9]+: from ')"
        counted "A8: no sign-in, no password at the server" 0 "$(count ': logon |password=(delegated|present)')"
        counted "A8: no plain credentials under Remote Guard" 0 "$(count "connecting with RCG but it's not TSRemoteGuard credentials")"
        expect "A8: the client gave up on its side (no credentials for NTLM)" has "SEC_E_NO_CREDENTIALS"
        expect "A8: 'Connection failed: ERRCONNECT_CONNECT_TRANSPORT_FAILED'" has "Connection failed: ERRCONNECT_CONNECT_TRANSPORT_FAILED (0x0002000D)"
        counted "A8: never asked for an account or a password" 0 "$(grep -acE "^tty: ($U|$P|The credentials were not accepted)" "$LOG")"
        expect "A8: never signed in" not has "signed in to the remote computer"
        no_panic
    else
        fail "A8: rt-server didn't offer Remote Guard"
    fi
    if rt_command "set remote-guard off" "^rt-server: control: remote-guard is off$"; then
        session A8b --no-credentials -- /remoteGuard
        rt_wait "$LOG" "^Connection failed|signed in to the remote computer|panicked" 40
        gone 1 "the server's refusal"
        expect "A8b: the server didn't offer it" srv_grep "^rt-server: connection [0-9]+: from 127\.0\.0\.1 \(.* remote-guard=off\)$"
        expect "A8b: the server refused the request" srv_grep "RDP_NEG_REQ::flags REDIRECTED_AUTHENTICATION_MODE_REQUIRED but disabled$"
        expect "A8b: 'Connection failed: ERRCONNECT_CONNECT_TRANSPORT_FAILED'" has "Connection failed: ERRCONNECT_CONNECT_TRANSPORT_FAILED (0x0002000D)"
        counted "A8b: no sign-in at the server" 0 "$(count ': logon ')"
        expect "A8b: never signed in" not has "signed in to the remote computer"
        counted "A8b: never asked for an account or a password" 0 "$(grep -acE "^tty: ($U|$P|The credentials were not accepted)" "$LOG")"
        no_panic
    else
        fail "A8b: rt-server didn't stop offering Remote Guard"
    fi
fi

# --- A14: the server ends the session -------------------------------------------------
# rt-server sends the error info (logoff 0xC; none; idle timeout 0x3), then Deactivate
# All and the ultimatum, and waits for the client to hang up. The session says what
# happened, closes its window and exits: 0 for a logoff or a disconnect, 1 for an error.
# It never reconnects after the server's own end.
# server_ends ID COMMAND ANSWER: a signed-in session, then the server's command, answered
# by the line ANSWER (grep -E) from the session's connection.
server_ends() {
    session "$1" "$RT_PASSWORD"
    signed_in || return 1
    local i
    for i in $(seq 50); do srv_grep "^rt-server: connection [0-9]+: activated$" && break; sleep 0.2; done
    srv_grep "^rt-server: connection [0-9]+: activated$" || { fail "$1: the server didn't activate the session"; stop_session; return 1; }
    rt_command "$2" "$3" 10 || { fail "$1: the server didn't run '$2'"; stop_session; return 1; }
}
# after_end: what every one of these ends has.
after_end() {
    expect "$CASE: no reconnection" not has_re "^reconnect"
    expect "$CASE: the client hung up after the server's close" srv_grep "^rt-server: connection [0-9]+: ended \(signed in: yes, the client hung up after the close\)$"
    no_panic
}
if want A14; then
    # First, with no session signed in: a logoff nobody takes is cancelled once unanswered
    # (rt_command), so that it doesn't end A14's session as soon as it signs in.
    m=$(mark "$W/rt-server.log")
    if rt_command logoff "^rt-server: connection [0-9]+: logoff " 1 > /dev/null; then
        fail "A14 (setup): a logoff ran with no session signed in"
    else
        expect "A14 (setup): a command no session took is cancelled" cancelled_since "$m" logoff
    fi
    if server_ends A14 logoff "^rt-server: connection [0-9]+: logoff \(errinfo 0x0000000C\), close sent$"; then
        gone 0 "the server's logoff"
        expect "A14: 'The remote session was logged off.'" has "The remote session was logged off."
        expect "A14: not 'disconnected', no failure" not has_re "^The remote session was disconnected|^Connection failed"
        after_end
    fi
    if server_ends A14b disconnect "^rt-server: connection [0-9]+: disconnect \(errinfo 0x00000000\), close sent$"; then
        gone 0 "the server's disconnect"
        expect "A14b: 'The remote session was disconnected.'" has "The remote session was disconnected."
        expect "A14b: not 'logged off', no failure" not has_re "^The remote session was logged off|^Connection failed"
        after_end
    fi
    if server_ends A14c "errinfo 3" "^rt-server: connection [0-9]+: errinfo 3 \(errinfo 0x00000003\), close sent$"; then
        gone 1 "the server's idle timeout"
        expect "A14c: 'Connection failed: ERRINFO_IDLE_TIMEOUT (0x00010003)'" has "Connection failed: ERRINFO_IDLE_TIMEOUT (0x00010003)"
        expect "A14c: not a logoff or a disconnect" not has_re "^The remote session was"
        after_end
    fi
    # (With automatic reconnecting off: else it waits for the computer, N4.)
    cp "$W/rt.rdp" "$W/rt.rdp.kept"
    printf 'autoreconnection enabled:i:0\r\n' >> "$W/rt.rdp"
    if server_ends A14d "errinfo 1A" "^rt-server: connection [0-9]+: errinfo 1A \(errinfo 0x0000001A\), close sent$"; then
        gone 0 "the server's restart"
        expect "A14d: 'The remote computer is restarting...'" has "The remote computer is restarting. Connect again in a few minutes."
        expect "A14d: no failure" not has_re "^Connection failed"
        after_end
    fi
    mv "$W/rt.rdp.kept" "$W/rt.rdp"
    if server_ends A14e "errinfo 19" "^rt-server: connection [0-9]+: errinfo 19 \(errinfo 0x00000019\), close sent$"; then
        gone 0 "the server's shutdown"
        expect "A14e: 'The remote computer is shutting down.'" has "The remote computer is shutting down."
        expect "A14e: no failure" not has_re "^Connection failed"
        after_end
    fi
fi

# --- N: a computer that can't reach its domain -------------------------------------------
# front [--insist]: it stands in front of rt-server from now on, which takes TLS alone.
front() {
    [ -n "${FRONT:-}" ] && { kill "$FRONT"; wait "$FRONT" 2> /dev/null; }
    python3 -I "$ROOT/tests/smoke/no-logon-servers.py" "$@" "$FRONT_PORT" "$RT_PORT" "$W/rt.crt" "$W/rt.key" "$RT_LIFETIME" > "$W/front.log" 2>&1 < /dev/null &
    FRONT=$!
    rt_wait "$W/front.log" "^front: listening" 5 || { fail "N: the stand-in didn't start: $(cat "$W/front.log")"; return 1; }
}
front_count() { grep -acF -- "$1" "$W/front.log"; }
WITHOUT="Sign in without NLA?"
UNREACHABLE="Connection failed: the remote computer can't reach its domain to check your account."
if want N; then
    rt_command "set nla off" "^rt-server: control: nla is off$" || fail "N: rt-server keeps NLA"
    if front; then
        session N "$RT_PASSWORD" --answer "$WITHOUT" y -- "/v:127.0.0.1:$FRONT_PORT"
        if signed_in; then
            pass "N: signed in without NLA"
            counted "N: asked once before that" 1 "$(asked_count "$WITHOUT")"
            counted "N: after one try with it" 1 "$(front_count "no logon servers")"
            counted "N: and one without" 1 "$(front_count "passed on")"
            counted "N: no password asked for again" 0 "$(asked_count "$P")"
            expect "N: the credentials went to the computer's own sign-in" srv_grep "^rt-server: connection [0-9]+: post-connect .*password=present"
            expect "N: the log says why" has "can't reach its domain to check the account; trying its own sign-in, without NLA"
            end_session
        fi
        no_panic
        before=$(front_count "passed on")
        session N5 "$RT_PASSWORD" --answer "$WITHOUT" n -- "/v:127.0.0.1:$FRONT_PORT"
        gone 0 "the user's no" 20
        counted "N5: asked once" 1 "$(asked_count "$WITHOUT")"
        counted "N5: no connection without NLA" "$before" "$(front_count "passed on")"
        expect "N5: and no failure" not has_re "^Connection failed"
        no_panic
        # Its certificate isn't checked ("connect and don't warn me"): it gets no password.
        cp "$W/rt.rdp" "$W/rt.rdp.kept"
        printf 'authentication level:i:0\r\n' >> "$W/rt.rdp"
        before=$(front_count "passed on")
        session N2 "$RT_PASSWORD" -- "/v:127.0.0.1:$FRONT_PORT"
        gone 1 "no way to check the account" 20
        expect "N2: says that the domain can't be reached" has "$UNREACHABLE"
        counted "N2: and nobody is asked" 0 "$(asked_count "$WITHOUT")"
        counted "N2: no connection without NLA" "$before" "$(front_count "passed on")"
        counted "N2: no password asked for again" 0 "$(asked_count "$P")"
        no_panic
        mv "$W/rt.rdp.kept" "$W/rt.rdp"
    fi
    if front --insist; then
        session N3 "$RT_PASSWORD" --answer "$WITHOUT" y -- "/v:127.0.0.1:$FRONT_PORT"
        gone 1 "a computer that insists on NLA" 20
        counted "N3: asked once" 1 "$(asked_count "$WITHOUT")"
        counted "N3: tried once without NLA" 1 "$(front_count "refused: NLA required")"
        expect "N3: says that the domain can't be reached" has "$UNREACHABLE"
        counted "N3: no password asked for again" 0 "$(asked_count "$P")"
        no_panic
    fi
    # The computer restarts, and comes back without its domain: waited for, and signed in
    # again with what the session holds. Down is a port that takes no connection.
    [ -n "${FRONT:-}" ] && { kill "$FRONT"; wait "$FRONT" 2> /dev/null; FRONT=; }
    rt_command "set nla on" "^rt-server: control: nla is on$" || fail "N: rt-server's NLA stays off"
    mkfifo "$W/relay-in"
    python3 "$ROOT/tests/smoke/ses-relay.py" "$FRONT_PORT" "$RT_PORT" < "$W/relay-in" > "$W/relay.log" 2>&1 &
    FRONT=$!
    exec {RELAY_IN}> "$W/relay-in"
    rt_wait "$W/relay.log" "^listening$" 5 || fail "N4: the relay didn't start"
    session N4 "$RT_PASSWORD" --answer "$WITHOUT" y -- "/v:127.0.0.1:$FRONT_PORT"
    if signed_in; then
        sleep 1
        rt_command "errinfo 1A" "errinfo 1A .*, close sent$" || fail "N4: the server didn't end it"
        rt_wait "$LOG" "^restarting: waiting" 5 && pass "N4: waits for the computer" || fail "N4: doesn't wait"
        sleep 4
        expect "N4: no connection while it still answers" not has "the remote computer is back"
        kill "$FRONT"; wait "$FRONT" 2> /dev/null; FRONT=
        exec {RELAY_IN}>&-
        rt_command "set nla off" "^rt-server: control: nla is off$" || fail "N4: rt-server keeps NLA"
        sleep 4
        expect "N4: nor while it is gone" not has "the remote computer is back"
        front
        rt_wait "$LOG" "^reconnected$" 15 && pass "N4: connected again" || fail "N4: not connected again: $(tail -3 "$LOG")"
        counted "N4: asked once before one without" 1 "$(asked_count "$WITHOUT")"
        counted "N4: after one try with NLA" 1 "$(front_count "no logon servers")"
        counted "N4: and one without" 1 "$(front_count "passed on")"
        counted "N4: no password asked for" 0 "$(asked_count "$P")"
        end_session
        no_panic
    fi
    # Back, it insists on NLA, and refuses the account for good: said, and not tried again
    # and again.
    [ -n "${FRONT:-}" ] && { kill "$FRONT"; wait "$FRONT" 2> /dev/null; FRONT=; }
    if front; then
        session N6 "$RT_PASSWORD" --answer "$WITHOUT" y -- "/v:127.0.0.1:$FRONT_PORT"
        if signed_in; then
            sleep 1
            rt_command "errinfo 1A" "errinfo 1A .*, close sent$" || fail "N6: the server didn't end it"
            rt_wait "$LOG" "^restarting: waiting" 5 || fail "N6: doesn't wait"
            kill "$FRONT"; wait "$FRONT" 2> /dev/null; FRONT=
            sleep 4
            rt_command "set nla on" "^rt-server: control: nla is on$" || fail "N6: rt-server's NLA stays off"
            front --insist --locked
            gone 1 "the refusal after the restart" 20
            counted "N6: tried once without NLA, as before, and once with it" 2 "$(grep -acF "the remote computer is back; connecting" "$LOG")"
            expect "N6: says why" has_re "^Connection failed"
        fi
        no_panic
    fi
    rt_command "set nla on" "^rt-server: control: nla is on$" || fail "N: rt-server's NLA stays off"
fi

# --- T: through an SSH tunnel ------------------------------------------------------------
if want T; then
    mkdir -p "$W/bin" && ln -sf "$ROOT/tests/smoke/fake-ssh.py" "$W/bin/ssh"
    export FAKE_SSH_LOG=$W/ssh.log FAKE_SSH_HOSTS="pc.smoke.invalid=127.0.0.1 127.0.0.77=127.0.0.1"
    BEFORE=$PATH; PATH=$W/bin:$PATH
    cp "$W/rt.rdp" "$W/rt.rdp.kept"
    printf 'full address:s:pc.smoke.invalid:%s\r\nrustytsc ssh tunnel:s:ada@lab\r\n' "$RT_PORT" > "$W/rt.rdp"
    ssh_pid() { awk '/^pid/ { p = $2 } END { print p }' "$FAKE_SSH_LOG"; }
    session T "$RT_PASSWORD"
    if signed_in; then
        pass "T: signed in to a computer that only the SSH computer knows"
        expect "T: ssh led there by its name" grep -q -- "-L [^ ]*/$RT_PORT:pc.smoke.invalid:$RT_PORT " "$FAKE_SSH_LOG"
        counted "T: with a folder that is the user's alone" 0 "$(grep '^mode' "$FAKE_SSH_LOG" | grep -vc 0o700)"
        counted "T: one ssh for it" 1 "$(grep -c '^args -N' "$FAKE_SSH_LOG")"
        kill "$(ssh_pid)"
        rt_wait "$LOG" "^reconnected$" 20 && pass "T: the tunnel broke, and the session is back through a new one" || fail "T: not back: $(tail -3 "$LOG")"
        counted "T: by the first try" 1 "$(grep -acE '^reconnecting: attempt' "$LOG")"
        counted "T: which is a second ssh" 2 "$(grep -c '^args -N' "$FAKE_SSH_LOG")"
        n=$(count ': logon ')
        rt_command "redirect 127.0.0.77" "redirection to 127.0.0.77 sent" || fail "T: no redirection sent"
        rt_wait "$LOG" "^ssh: the tunnel leads to 127.0.0.77 too$" 10 && pass "T: sent on to another computer, the tunnel leads there too" || fail "T: no way there: $(tail -3 "$LOG")"
        for i in $(seq 50); do [ "$(count ': logon ')" -gt "$n" ] && break; sleep 0.2; done
        [ "$(count ': logon ')" -gt "$n" ] && pass "T: and signed in there" || fail "T: not signed in there: $(tail -3 "$LOG")"
        counted "T: with no other ssh" 2 "$(grep -c '^args -N' "$FAKE_SSH_LOG")"
        end_session
        sleep 0.3
        expect "T: ssh ended with the session" not kill -0 "$(ssh_pid)"
        expect "T: and its folder is gone" not ls -d "$XDG_RUNTIME_DIR"/rustytsc-ssh-*
    fi
    no_panic

    export FAKE_SSH_PASSWORD=through
    session T2 "$RT_PASSWORD" --answer "ada@lab's password:" wrong --answer "ada@lab's password:" through
    if signed_in; then
        counted "T2: ssh's password asked for again after a wrong one" 2 "$(asked_count "ada@lab's password:")"
        end_session
    fi
    no_panic
    unset FAKE_SSH_PASSWORD

    # (Not named by --cert-fingerprint, as session does.)
    CASE=T3 LOG=$W/T3.log SERVER_MARK=$(mark "$W/rt-server.log")
    python3 "$ROOT/tests/smoke/pty-run.py" "$LOG" 90 --answer "Connect anyway?" a -- "$BIN/rustytsc-session" "$W/rt.rdp" --trust-file /w:1600 /h:900 \
        --credentials-fd=9 9< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") < /dev/null &
    SPID=$!
    if signed_in; then
        store=$XDG_CONFIG_HOME/freerdp
        expect "T3: the certificate is kept for that tunnel" [ -f "$store/ssh-ada@lab/server/pc.smoke.invalid_$RT_PORT.pem" ]
        expect "T3: and not for a computer of that name here" [ ! -e "$store/server/pc.smoke.invalid_$RT_PORT.pem" ]
        end_session
    fi
    no_panic

    # Kerberos (tests/smoke/fake-kdc.py stands in for a domain controller, which knows nobody:
    # the sign-in then goes on by NTLM). KDC and DNS have ports of their own here.
    KDC_PORT=$(( FRONT_PORT + 200 )) DNS_PORT=$(( FRONT_PORT + 400 ))
    python3 "$ROOT/tests/smoke/fake-kdc.py" "$KDC_PORT" "$DNS_PORT" > "$W/kdc.log" 2>&1 &
    FAKE_KDC=$!
    rt_wait "$W/kdc.log" "^listening$" 5 || fail "K: no stand-in: $(cat "$W/kdc.log")"
    HOSTS=$FAKE_SSH_HOSTS
    # k_session ID HOSTS RESOLV [MORE...]: a sign-in as an account of the domain.
    k_session() {
        local id=$1
        export FAKE_SSH_HOSTS="$HOSTS $2" FAKE_SSH_RESOLV="$3"
        shift 3
        KDC_MARK=$(mark "$W/kdc.log") SSH_MARK=$(mark "$FAKE_SSH_LOG")
        local started=$(date +%s)
        RT_USER=${K_USER:-"corp.smoke.invalid\\rustytsc-test"} session "$id" "$RT_PASSWORD" -- "$@"
        signed_in || return 1
        TOOK=$(( $(date +%s) - started ))
        pass "$id: signed in ($TOOK s)"
        end_session
        no_panic
    }
    kdc_count() { since "$W/kdc.log" "$KDC_MARK" | grep -c -- "$1"; }
    if k_session K1 "corp.smoke.invalid:88=127.0.0.1:$KDC_PORT" no; then
        [ "$(kdc_count "^kdc: asked for CORP.SMOKE.INVALID about rustytsc-test")" -ge 1 ] && pass "K1: the realm's own server was asked, through the tunnel" || fail "K1: it wasn't: $(cat "$W/kdc.log")"
        expect "K1: which the log says" has "kerberos: CORP.SMOKE.INVALID's server is corp.smoke.invalid:88, through the SSH tunnel"
        counted "K1: nothing was run on the SSH computer" 0 "$(since "$FAKE_SSH_LOG" "$SSH_MARK" | grep -c '^ran')"
    fi
    if k_session K2 "10.9.9.9:53=127.0.0.1:$DNS_PORT dc1.corp.smoke.invalid:750=127.0.0.1:$KDC_PORT" "nameserver 10.9.9.9"; then
        counted "K2: DNS was asked there, once" 1 "$(kdc_count "^dns: asked for _kerberos._tcp.corp.smoke.invalid type 33$")"
        [ "$(kdc_count "^kdc: asked for CORP.SMOKE.INVALID about rustytsc-test")" -ge 1 ] && pass "K2: and the server it names" || fail "K2: not the server it names: $(tail -3 "$LOG")"
    fi
    if k_session K3 "dc9.smoke.invalid:88=127.0.0.1:$KDC_PORT" no "--set=rustytsc kerberos server:s:dc9.smoke.invalid"; then
        expect "K3: the server the file names" has "kerberos: CORP.SMOKE.INVALID's server is dc9.smoke.invalid:88, through the SSH tunnel"
    fi
    if k_session K4 "" no; then
        expect "K4: no server: said so" has "kerberos: no server of CORP.SMOKE.INVALID's was found through the SSH tunnel"
        [ "$TOOK" -le 12 ] && pass "K4: and no long wait for one" || fail "K4: it took $TOOK s"
        expect "K4: no configuration is left" not ls -d "$XDG_RUNTIME_DIR"/rustytsc-krb5-*
    fi
    # An account that names no domain is of this computer's own.
    printf '[libdefaults]\n default_realm = CORP.SMOKE.INVALID\n[realms]\n CORP.SMOKE.INVALID = {\n  kdc = 127.0.0.1:1\n }\n' > "$W/krb5.conf"
    export KRB5_CONFIG=$W/krb5.conf
    if K_USER=rustytsc-test k_session K5 "corp.smoke.invalid:88=127.0.0.1:$KDC_PORT" no; then
        [ "$(kdc_count "^kdc: asked for CORP.SMOKE.INVALID about rustytsc-test")" -ge 1 ] && pass "K5: this computer's own domain, asked through the tunnel" || fail "K5: not asked: $(grep -a erberos "$LOG" | tail -3)"
    fi
    unset KRB5_CONFIG
    kill "$FAKE_KDC"; wait "$FAKE_KDC" 2> /dev/null; FAKE_KDC=
    export FAKE_SSH_HOSTS=$HOSTS; unset FAKE_SSH_RESOLV

    sed -i "s/^full address.*/full address:s:pc.smoke.invalid:1\r/" "$W/rt.rdp"
    session T4 "$RT_PASSWORD"
    gone 1 "a port nobody listens on" 20
    expect "T4: says why, and who says it" has "Connection failed: ada@lab can't connect to it: Connection refused"
    counted "T4: found out once" 1 "$(grep -ac 'open failed' "$LOG")"
    no_panic
    export FAKE_SSH_PASSWORD=through
    session T5 "$RT_PASSWORD" --answer "ada@lab's password:" a --answer "ada@lab's password:" b --answer "ada@lab's password:" c
    gone 1 "ssh's refusal" 20
    expect "T5: says why" has "Connection failed: no SSH tunnel through ada@lab: ada@lab: Permission denied"
    no_panic
    unset FAKE_SSH_PASSWORD FAKE_SSH_HOSTS
    mv "$W/rt.rdp.kept" "$W/rt.rdp"
    PATH=$BEFORE
fi

# rt-server itself: a command it doesn't know is said so, not taken as another; one that
# waits for a connection isn't lost to the next; every client hung up after a close.
rt_command "set remote-guard maybe" "^rt-server: control: unknown command \"set remote-guard maybe\"$" \
    && pass "rt-server: an unknown command is refused" || fail "rt-server: an unknown command wasn't refused"
if rt_command logoff "^rt-server: control: queued \"logoff\"$" && rt_command disconnect "^rt-server: control: busy: \"logoff\" isn't taken yet$" \
    && rt_command cancel "^rt-server: control: cancelled \"logoff\"$"; then
    pass "rt-server: with nobody signed in, a second command is refused and the first kept"
else
    fail "rt-server: two commands with nobody signed in: $(tail -3 "$W/rt-server.log" | tr '\n' ';')"
fi
grep -aq "^rt-server: connection [0-9]*: the client didn't hang up" "$W/rt-server.log" \
    && fail "rt-server: a client didn't hang up after the close" || pass "rt-server: every client hung up after its close"

if [ "$KEEP" = --keep ]; then
    # Left running on purpose: not stopped at the exit.
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY, rt-server on $RT_HOST, logs in $W"
    kill "$WATCHDOG" 2> /dev/null
else
    stop
fi
[ $FAILED = 0 ] && echo "all passed (logs in $W)" || echo "some failed (logs in $W)"
exit $FAILED
