# Shared by the smoke scripts that sign in for real, sourced after headless-sway.sh:
# rt-server, our own test server (tests/testserver), on this machine. Unlike
# FreeRDP's Sample it checks the password (NLA against the one account it is given), can
# offer restricted admin and Remote Credential Guard, logs what reached it in plain
# lines ("rt-server: ..."), and takes commands through a FIFO: ending the session as a
# server does (logoff, disconnect, an error code) and changing what it offers. Set W (the
# script's scratch folder) and ROOT first. Needs gcc, openssl, and FreeRDP's test-server
# build tree (scripts/test-server.sh builds both).

# Each script has a port of its own (scripts/smoke.sh --check sees to it): smoke scripts
# run side by side.
: "${RT_PORT:?set RT_PORT (a port for this script alone) before sourcing rt-server.sh}"
RT_HOST=127.0.0.1:$RT_PORT
# The one account it signs in.
RT_USER=rustytsc-test
RT_PASSWORD=test-server
# Set by rt_build_server.
RT_BIN=
# How long the server runs at most (seconds): set it a little above the script's watchdog,
# so that a run that dies without its cleanup (SIGKILL) doesn't keep the port.
RT_LIFETIME=${RT_LIFETIME:-600}

# rt_wait FILE PATTERN [SECONDS]: wait until the file has a line matching it (grep -E).
rt_wait() {
    local i
    for i in $(seq $(( ${3:-30} * 10 ))); do
        grep -aqE "$2" "$1" 2> /dev/null && return 0
        sleep 0.1
    done
    return 1
}

# rt_build_server: sets RT_BIN, the build of this worktree's tests/testserver against the
# FreeRDP tree as it is now, built if there is none (seconds; the first time FreeRDP's
# tree too, minutes): before a script starts its watchdog.
rt_build_server() {
    [ -n "${RT_BIN:-}" ] && return 0
    echo "building rt-server (seconds; the first time FreeRDP's test server tree too, minutes: $W/rt-build.log)"
    bash "$ROOT/scripts/test-server.sh" --build-rt-server > "$W/rt-build.log" 2>&1 \
        || { echo "building rt-server failed: $(tail -1 "$W/rt-build.log") (see $W/rt-build.log)"; return 2; }
    RT_BIN=$(sed -n 's/^built: //p' "$W/rt-build.log" | tail -1)
    [ -x "$RT_BIN" ] || { echo "no rt-server built (see $W/rt-build.log)"; RT_BIN=; return 2; }
}

# rt_start_server [--nla] [--restricted-admin] [--remote-guard]: start it with the account
# and a certificate made for the run, for RT_LIFETIME seconds at most. Sets RT_FP
# (sha256:aa:bb:…, for --cert-fingerprint) and RT_PID (timeout's, which passes a TERM on);
# its output (and FreeRDP's negotiation lines) goes to $W/rt-server.log.
rt_start_server() {
    # Built again if another worktree's prune took it since rt_build_server.
    [ -x "${RT_BIN:-}" ] || RT_BIN=
    rt_build_server || return 2
    if (exec 3<>"/dev/tcp/127.0.0.1/$RT_PORT") 2> /dev/null; then
        echo "port $RT_PORT is in use (another test server?)"
        return 2
    fi
    openssl req -x509 -newkey rsa:2048 -nodes -keyout "$W/rt.key" -out "$W/rt.crt" -days 2 \
        -subj /CN=127.0.0.1 -addext subjectAltName=IP:127.0.0.1 2> /dev/null || { echo "openssl failed"; return 2; }
    RT_FP=sha256:$(openssl x509 -in "$W/rt.crt" -noout -fingerprint -sha256 | sed 's/.*=//' | tr 'A-F' 'a-f')
    rm -f "$W/rt-control"
    mkfifo "$W/rt-control" || return 2
    WLOG_FILTER=com.freerdp.core.nego:INFO timeout "$RT_LIFETIME" stdbuf -oL -eL "$RT_BIN" --port="$RT_PORT" --cert="$W/rt.crt" \
        --key="$W/rt.key" --account="$RT_USER:$RT_PASSWORD" --control="$W/rt-control" "$@" \
        > "$W/rt-server.log" 2>&1 < /dev/null &
    RT_PID=$!
    if ! rt_wait "$W/rt-server.log" "^rt-server: listening on |^rt-server: can't" 10 || ! grep -aq "^rt-server: listening on " "$W/rt-server.log"; then
        echo "rt-server didn't start:"; cat "$W/rt-server.log"
        return 2
    fi
}

# rt_command LINE EXPECTED [SECONDS]: give it a command, and wait (5 s, or SECONDS) for
# its answer, a line matching EXPECTED (grep -E), among the lines after it. A write to a
# FIFO nobody reads blocks: hence the timeout. Unanswered, the command is cancelled (and
# the cancel answered before it returns), so that a connection command no session took
# doesn't end the next case's session.
rt_command() {
    local m i
    m=$(wc -l < "$W/rt-server.log")
    rt_send "$1" || return 1
    for i in $(seq $(( ${3:-5} * 5 ))); do
        tail -n +"$(( m + 1 ))" "$W/rt-server.log" | grep -aqE "$2" && return 0
        sleep 0.2
    done
    echo "rt-server didn't answer '$1' with /$2/: cancelled"
    m=$(wc -l < "$W/rt-server.log")
    rt_send cancel || return 1
    for i in $(seq 25); do
        tail -n +"$(( m + 1 ))" "$W/rt-server.log" | grep -aqE "^rt-server: control: (cancelled|nothing queued)" && return 1
        sleep 0.2
    done
    echo "rt-server didn't answer 'cancel'"
    return 1
}
rt_send() {
    timeout 5 bash -c 'printf "%s\n" "$1" > "$2"' _ "$1" "$W/rt-control" || { echo "rt-server took no command"; return 1; }
}

rt_stop_server() {
    [ -n "${RT_PID:-}" ] && kill "$RT_PID" 2> /dev/null
    RT_PID=
}

# rt_rdp FILE [LINE...]: a connection file for it, with the lines given added.
rt_rdp() {
    local f=$1
    shift
    { printf 'full address:s:%s\r\nusername:s:%s\r\n' "$RT_HOST" "$RT_USER"; [ $# = 0 ] || printf '%s\r\n' "$@"; } > "$f"
}
