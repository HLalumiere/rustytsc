#!/usr/bin/env bash
# Smoke test for the RD Gateway, without one: sessions through a stand-in for it
# (tests/smoke/fake-gateway.py: a WebSocket, NTLM, a password it checks) to rt-server, our
# own test server (tests/smoke/rt-server.sh), all on this machine. The computer is
# pc.smoke.invalid, a name with no address: only the gateway knows where it is, so a
# session that reached it came through there. The questions are answered on a terminal
# (tests/smoke/pty-run.py); the gateway logs each sign-in, never a password. These are the
# live cases (tests/live/cases.toml) and the findings of the review of 2026-12-26 it
# stands in for:
#   A36  a wrong password for the gateway: it is refused once, not sent again by itself
#        and not saved; the question comes again and says so, and the right one connects;
#   A12  that session signs in to the computer and shows its desktop, and the test
#        server's one connection is the one the gateway passed through;
#   R19  (#19) where the computer gets the gateway's password too, the question says so
#        and names both; they are saved for the gateway, and the next session signs in
#        with them with nobody there to ask;
#   R6   (#6) a file from elsewhere that names this gateway and a computer of its own
#        choosing doesn't get the saved password: the question names both, and refused,
#        nothing is sent to the gateway;
#   R9   (#9) a saved password that the gateway refuses is sent once, then asked for
#        (the new one connects, and is saved in its place); with nobody to ask, the
#        session ends after that one refusal.
#   T    the gateway reached through an SSH tunnel;
#   G    what the computer sends right after its TLS handshake comes in one packet of the
#        gateway's, behind a keep-alive: the sign-in goes on (FreeRDP 3.35 waited for more).
# Not covered here: a real gateway (its two HTTP channels, RPC and UDP transports,
# Kerberos, terms of use, policies): A12's live case keeps that. The questions in the
# app's dialogs rather than on a terminal have their words from the same request.
#
# Usage: scripts/gateway-smoke.sh [--keep]
#   CASES="A36" runs only those (A36 with A12; R19, R6 and R9 as R, one after the other). It
#   runs itself inside tests/smoke/headless-env.sh (a private bus and a throwaway keyring:
#   the saved credentials never reach yours). Build first: scripts/cargo.sh build -p
#   rustytsc-session. Logs in /tmp/rt-gateway (SMOKE_DIR), the gateway on 127.0.0.1:33935
#   (GATEWAY_PORT), rt-server on 33936 (RT_PORT). Interrupted (INT, TERM, a hangup), past 3
#   minutes, or ended early by an error, it stops the sessions, the gateway, the server and
#   sway; killed outright (KILL), the two servers still end a minute after the watchdog
#   would have fired.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# Inside the headless environment; --keep keeps it too (its bus, folders and sway).
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-gateway}
FAILED=0
source "$ROOT/tests/smoke/headless-sway.sh"
RT_PORT=${RT_PORT:-33936}
source "$ROOT/tests/smoke/rt-server.sh"
GATEWAY_PORT=${GATEWAY_PORT:-33935}
GATEWAY=127.0.0.1
COMPUTER=pc.smoke.invalid
# The gateway's own account; it knows the computer's (RT_USER) too.
GW_USER=gateway-test
GW_PASSWORD=test-gateway

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
# run ID: the case is to run (all of them without CASES).
run() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }
[ -x "$BIN/rustytsc-session" ] || { echo "$BIN/rustytsc-session is missing: scripts/cargo.sh build -p rustytsc-session"; exit 2; }
for tool in grim swaymsg python3 openssl gcc stdbuf; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done
# Its passwords go to the keyring: only ever headless-env.sh's throwaway one.
case "${GNOME_KEYRING_CONTROL:-}" in
    "$RT_HEADLESS_DIR"/*) ;;
    *) echo "the keyring isn't headless-env's throwaway one (GNOME_KEYRING_CONTROL=${GNOME_KEYRING_CONTROL:-unset}; is gnome-keyring installed?)"; exit 2 ;;
esac

# This run's sessions (see smoke_kill), their terminals, the servers and sway.
OURS="^$BIN/rustytsc-session( |$)"
GW_PID=
stop() {
    # Once, and whole: a signal (a second Ctrl+C, the watchdog) can't cut it short, and
    # the watchdog goes first, so it can't report a stop that a normal end is making.
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "$OURS"
    smoke_kill KILL "$OURS"
    smoke_kill TERM "tests/smoke/pty-run\.py "
    [ -n "$GW_PID" ] && kill "$GW_PID" 2> /dev/null
    rt_stop_server
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the sessions, the gateway, the server and sway"; stop; exit 130' INT TERM HUP
# Any other way out (set -u on an unset name, an exit of a helper) stops them too.
trap stop EXIT

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
rt_build_server || exit 2
smoke_start_sway < /dev/null || { stop; exit 2; }
SECS=180
RT_LIFETIME=$(( SECS + 60 ))
smoke_watchdog "$SECS"

# --- Helpers -----------------------------------------------------------------------------

GW_LOG=$W/gateway.log
RT_LOG=$W/rt-server.log
has() { grep -aqF -- "$1" "${2:-$LOG}" 2> /dev/null; }
# want WHAT TEXT [LOG]: the log has that text. never WHAT TEXT [LOG]: it hasn't.
want() { has "$2" "${3:-$LOG}" && pass "$1" || fail "$1 (no '$2' in ${3:-$LOG})"; }
never() { has "$2" "${3:-$LOG}" && fail "$1 ('$2' in ${3:-$LOG})" || pass "$1"; }
# equal WHAT GOT EXPECTED.
equal() { [ "$2" = "$3" ] && pass "$1" || fail "$1 (got $2, not $3; see $GW_LOG and $RT_LOG)"; }

# gw_accounts GATEWAY_PASSWORD COMPUTER_PASSWORD: what the gateway takes from now on, for its
# own account and for the computer's.
gw_accounts() {
    printf '%s:%s\n' "$GW_USER" "$1" "$RT_USER" "$2" > "$W/accounts.new" && mv "$W/accounts.new" "$W/accounts"
}
gw_start() {
    if (exec 3<>"/dev/tcp/127.0.0.1/$GATEWAY_PORT") 2> /dev/null; then
        echo "port $GATEWAY_PORT is in use (another run?)"
        return 2
    fi
    openssl req -x509 -newkey rsa:2048 -nodes -keyout "$W/gw.key" -out "$W/gw.crt" -days 2 \
        -subj /CN=gateway -addext subjectAltName=IP:127.0.0.1 2> /dev/null || { echo "openssl failed"; return 2; }
    GW_FP=sha256:$(openssl x509 -in "$W/gw.crt" -noout -fingerprint -sha256 | sed 's/.*=//' | tr 'A-F' 'a-f')
    timeout "$RT_LIFETIME" python3 "$ROOT/tests/smoke/fake-gateway.py" --port "$GATEWAY_PORT" --cert "$W/gw.crt" --key "$W/gw.key" \
        --accounts "$W/accounts" --computer "$COMPUTER" --to "$RT_PORT" > "$GW_LOG" 2>&1 < /dev/null &
    GW_PID=$!
    rt_wait "$GW_LOG" "^gateway: listening on " 10 || { echo "the gateway didn't start:"; cat "$GW_LOG"; return 2; }
}
# mark: what the gateway and the server log from here on is the next check's.
mark() { GW_AT=$(wc -l < "$GW_LOG"); RT_AT=$(wc -l < "$RT_LOG"); }
# gw TEXT, rt TEXT: how many lines of the gateway's (the server's) log since the mark have it.
gw() { tail -n +"$(( GW_AT + 1 ))" "$GW_LOG" | grep -acF -- "$1"; }
rt() { tail -n +"$(( RT_AT + 1 ))" "$RT_LOG" | grep -acE -- "$1"; }

# file NAME SAME: a connection file for the computer through the gateway; SAME 1: the
# gateway's credentials sign in to the computer too.
file() {
    printf 'full address:s:%s\r\ngatewayhostname:s:%s\r\ngatewayusagemethod:i:1\r\npromptcredentialonce:i:%s\r\n' \
        "$COMPUTER" "$GATEWAY:$GATEWAY_PORT" "$2" > "$W/$1.rdp"
}
SESSION=("$BIN/rustytsc-session")
# asked LOG FILE [--answer PROMPT REPLY]... -- [SWITCH...]: a session on a terminal that
# answers so. unasked LOG FILE [SWITCH...]: one with no terminal: a question is a refusal.
# Both set LOG and SPID.
asked() {
    local file=$2 answers=()
    LOG=$1
    shift 2
    while [ "$1" != -- ]; do answers+=("$1"); shift; done
    shift
    python3 "$ROOT/tests/smoke/pty-run.py" "$LOG" 40 "${answers[@]}" -- "${SESSION[@]}" "$file" /w:800 /h:600 \
        --cert-fingerprint="$GW_FP" --cert-fingerprint="$RT_FP" "$@" &
    SPID=$!
}
unasked() {
    local file=$2
    LOG=$1
    shift 2
    setsid "${SESSION[@]}" "$file" /w:800 /h:600 --cert-fingerprint="$GW_FP" --cert-fingerprint="$RT_FP" "$@" > "$LOG" 2>&1 < /dev/null &
    SPID=$!
}
# signed_in WHAT: the session signs in to the computer (within 30 s).
signed_in() {
    rt_wait "$LOG" "signed in to the remote computer" 30 && pass "$1" || { fail "$1 (see $LOG and $GW_LOG)"; return 1; }
}
# ended WHAT STATUS: the session ends by itself within 20 s, not signed in, with STATUS (0:
# the user said no; 1: a failure, which a question with nobody to ask is).
ended() {
    local i rc
    for i in $(seq 100); do smoke_child "$SPID" || break; sleep 0.2; done
    if smoke_child "$SPID"; then
        fail "$1 (still running after 20 s, see $LOG)"
        end_session
        return
    fi
    wait "$SPID"; rc=$?
    [ $rc = "$2" ] && ! has "signed in to the remote computer" && pass "$1, status $2" || fail "$1 (exit $rc, see $LOG)"
}
end_session() {
    smoke_term "$OURS" 5
    smoke_kill KILL "$OURS"
    wait "$SPID" 2> /dev/null
}

# --- The cases ---------------------------------------------------------------------------

BOTH="Signing in to the gateway $GATEWAY and to the remote computer $COMPUTER, with the same credentials"

# A36 and A12: an account for the gateway, another for the computer.
case_A36() {
    local i seen=
    mark
    asked "$W/A36.log" "$W/apart.rdp" \
        --answer "Username for the gateway" "$GW_USER" --answer "Password:" not-the-password --answer "Remember these credentials" y \
        --answer "Username for the gateway" "$GW_USER" --answer "Password:" "$GW_PASSWORD" --answer "Remember these credentials" n \
        --answer "Username for the remote computer" "$RT_USER" --answer "Password:" "$RT_PASSWORD" --answer "Remember these credentials" n \
        -- --trust-file
    if signed_in "A36: after a wrong password for the gateway, the right one connects"; then
        want "A36: the second question says that the first wasn't accepted" "tty: The credentials were not accepted. Try again."
        equal "A36: the gateway refused one sign-in: the wrong password isn't sent again" "$(gw "sign-in as $GW_USER refused")" 1
        equal "A36: and accepted one" "$(gw "sign-in as $GW_USER accepted")" 1
        never "A36: the gateway's question doesn't speak of the computer, which has its own" "$BOTH"
        equal "A12: the gateway was asked for the computer" "$(gw "asked for $COMPUTER:3389")" 1
        equal "A12: the gateway passed one connection through" "$(gw "passed through")" 1
        equal "A12: the test server had that one connection" "$(rt "^rt-server: connection [0-9]+: from ")" 1
        equal "A12: signed in there with the computer's account" "$(rt "logon nla=yes user=\"$RT_USER\" .*password=delegated")" 1
        for i in $(seq 25); do
            grim -t ppm "$W/A12.ppm" && python3 "$ROOT/tests/smoke/pix.py" "$W/A12.ppm" near 700 400 900 600 160 160 160 4 0.95 > "$W/A12.pix" && { seen=1; break; }
            sleep 0.2
        done
        [ -n "$seen" ] && pass "A12: the computer's desktop is shown" || fail "A12: no desktop in $W/A12.ppm ($(cat "$W/A12.pix"))"
        never "A36: the refused password isn't saved" "keyring: saved"
    fi
    end_session
}

# T: the gateway itself through an SSH tunnel (tests/smoke/fake-ssh.py stands in for ssh).
case_T() {
    mkdir -p "$W/bin" && ln -sf "$ROOT/tests/smoke/fake-ssh.py" "$W/bin/ssh"
    { cat "$W/apart.rdp"; printf 'rustytsc ssh tunnel:s:ada@lab\r\n'; } > "$W/tunnel.rdp"
    mark
    FAKE_SSH_LOG=$W/ssh.log PATH=$W/bin:$PATH asked "$W/T.log" "$W/tunnel.rdp" \
        --answer "Username for the gateway" "$GW_USER" --answer "Password:" "$GW_PASSWORD" --answer "Remember these credentials" n \
        --answer "Username for the remote computer" "$RT_USER" --answer "Password:" "$RT_PASSWORD" --answer "Remember these credentials" n \
        -- --trust-file
    signed_in "T: signed in through the gateway, and that through the tunnel"
    grep -q -- "-L [^ ]*:$GATEWAY:$GATEWAY_PORT " "$W/ssh.log" && pass "T: ssh leads to the gateway" || fail "T: ssh was told $(grep ^args "$W/ssh.log")"
    grep -qF "$COMPUTER" "$W/ssh.log" && fail "T: ssh was sent to the computer" || pass "T: which alone knows the computer"
    equal "T: the gateway passed one connection through" "$(gw "passed through")" 1
    end_session
}

# G: the computer's session tickets and its answer to the sign-in in one packet.
case_G() {
    mark
    touch "$W/accounts.together"
    asked "$W/G.log" "$W/apart.rdp" \
        --answer "Username for the gateway" "$GW_USER" --answer "Password:" "$GW_PASSWORD" --answer "Remember these credentials" n \
        --answer "Username for the remote computer" "$RT_USER" --answer "Password:" "$RT_PASSWORD" --answer "Remember these credentials" n \
        -- --trust-file
    signed_in "G: signed in with the computer's first messages in one packet"
    [ "$(gw "bytes behind a keep-alive")" -ge 1 ] && pass "G: they came so" || fail "G: they didn't come so (see $GW_LOG)"
    rm "$W/accounts.together"
    end_session
}

# R19, R6 and R9: the gateway's credentials saved, then a file from elsewhere, then changed.
case_R() {
    mark
    asked "$W/R19.log" "$W/same.rdp" --answer "Username for the gateway" "$RT_USER" --answer "Password:" "$RT_PASSWORD" \
        --answer "Remember these credentials" y -- --trust-file
    signed_in "R19: the gateway's credentials sign in to the computer too"
    want "R19: the question says so, and names both" "tty: $BOTH"
    rt_wait "$LOG" "keyring: saved the credentials for the gateway $GATEWAY" 10 \
        && pass "R19: they are saved for the gateway" || fail "R19: they weren't saved (see $LOG)"
    end_session
    # The control for R6: the user's own file gets them, with nobody to ask.
    mark
    unasked "$W/R19-saved.log" "$W/same.rdp" --trust-file
    signed_in "R19: the next session signs in with them, asking nothing"
    equal "R19: one sign-in at the gateway" "$(gw "sign-in as $RT_USER accepted")" 1
    end_session

    # The same settings from elsewhere, refused (Ctrl+D at the password).
    mark
    asked "$W/R6.log" "$W/same.rdp" --answer "Username for the gateway" "$RT_USER" --answer "Password:" $'\x04' -- --connect-untrusted
    ended "R6: a file from elsewhere, its question refused: the session ends" 0
    want "R6: it asks before the saved credentials are used" "keyring: asking before the credentials saved for the gateway $GATEWAY are used"
    want "R6: the question names the gateway and the computer" "tty: $BOTH"
    never "R6: the saved credentials aren't used" "with the saved credentials"
    [ "$(gw ": open")" -ge 1 ] && pass "R6: it had reached the gateway" || fail "R6: it never reached the gateway, so the next check proves nothing"
    equal "R6: no sign-in was sent to the gateway" "$(gw "sign-in as")" 0
    equal "R6: and nothing reached the computer" "$(rt "^rt-server: connection [0-9]+: from ")" 0

    # The password changed at the gateway: the saved one is refused, then asked for.
    gw_accounts "$GW_PASSWORD" changed-once
    mark
    asked "$W/R9.log" "$W/apart.rdp" \
        --answer "Username for the gateway" "$RT_USER" --answer "Password:" changed-once --answer "Remember these credentials" y \
        --answer "Username for the remote computer" "$RT_USER" --answer "Password:" "$RT_PASSWORD" --answer "Remember these credentials" n \
        -- --trust-file
    signed_in "R9: the saved password refused, the new one connects"
    want "R9: the saved one was tried first" "with the saved credentials"
    equal "R9: once" "$(gw "sign-in as $RT_USER refused")" 1
    want "R9: then the question says that it wasn't accepted" "tty: The credentials were not accepted. Try again."
    rt_wait "$LOG" "keyring: saved the credentials for the gateway $GATEWAY" 10 \
        && pass "R9: the new one is saved in its place" || fail "R9: the new one wasn't saved (see $LOG)"
    end_session

    # Changed again, with nobody to ask.
    gw_accounts "$GW_PASSWORD" changed-twice
    mark
    unasked "$W/R9-nobody.log" "$W/apart.rdp" --trust-file
    ended "R9: with nobody to ask, the session ends" 1
    want "R9: and says why" "The connection needs an answer from you, and there is no terminal to ask on."
    want "R9: with nobody to ask, the saved one was tried" "with the saved credentials"
    equal "R9: with nobody to ask, once" "$(gw "sign-in as $RT_USER refused")" 1
}

gw_accounts "$GW_PASSWORD" "$RT_PASSWORD"
rt_start_server --nla || { stop; exit 2; }
gw_start || { stop; exit 2; }
file apart 0
file same 1
for c in A36 T G R; do
    run "$c" && "case_$c"
done
grep -a "trouble:" "$GW_LOG" && fail "the gateway met something it didn't expect"

if [ "$KEEP" = --keep ]; then
    # Left running on purpose: not stopped at the exit.
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY, the gateway on $GATEWAY:$GATEWAY_PORT, rt-server on $RT_HOST, logs in $W"
    kill "$WATCHDOG" 2> /dev/null
else
    stop
fi
[ $FAILED = 0 ] && echo "all passed (logs in $W)" || echo "some failed (logs in $W)"
exit $FAILED
