# Shared by the smoke scripts that sign in for real, sourced after headless-sway.sh:
# rt-server, our own test server (tests/testserver/rt-server.c), on this machine. Unlike
# FreeRDP's Sample it checks the password (NLA against the one account it is given), can
# offer restricted admin and Remote Credential Guard, logs what reached it in plain
# lines ("rt-server: ..."), and takes commands through a FIFO: ending the session as a
# server does (logoff, disconnect, an error code) and changing what it offers. Set W (the
# script's scratch folder) and ROOT first. Needs gcc, openssl, and FreeRDP's test-server
# build tree (scripts/test-server.sh builds both).

# 33892: 33890 is the runner's Sample, 33891 the smoke scripts'.
RT_PORT=${RT_PORT:-33892}
RT_HOST=127.0.0.1:$RT_PORT
# The one account it signs in.
RT_USER=rustytsc-test
RT_PASSWORD=test-server
RT_BIN=$HOME/.cache/rustytsc/rt-server/rt-server

# rt_wait FILE PATTERN [SECONDS]: wait until the file has a line matching it (grep -E).
rt_wait() {
    local i
    for i in $(seq $(( ${3:-30} * 5 ))); do
        grep -aqE "$2" "$1" 2> /dev/null && return 0
        sleep 0.2
    done
    return 1
}

# rt_build_server: build it if it isn't, or if its source is newer (seconds; the first
# time FreeRDP's tree too, minutes): before a script starts its watchdog.
rt_build_server() {
    [ -x "$RT_BIN" ] && [ ! "$ROOT/tests/testserver/rt-server.c" -nt "$RT_BIN" ] && return 0
    echo "building rt-server (see $W/rt-build.log)"
    bash "$ROOT/scripts/test-server.sh" --build-rt-server > "$W/rt-build.log" 2>&1 \
        || { echo "building rt-server failed (see $W/rt-build.log)"; return 2; }
}

# rt_start_server [--nla] [--restricted-admin] [--remote-guard]: start it with the account
# and a certificate made for the run. Sets RT_FP (sha256:aa:bb:…, for --cert-fingerprint)
# and RT_PID; its output (and FreeRDP's negotiation lines) goes to $W/rt-server.log.
rt_start_server() {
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
    WLOG_FILTER=com.freerdp.core.nego:INFO stdbuf -oL -eL "$RT_BIN" --port="$RT_PORT" --cert="$W/rt.crt" \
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
# FIFO nobody reads blocks: hence the timeout.
rt_command() {
    local m
    m=$(wc -l < "$W/rt-server.log")
    timeout 5 bash -c 'printf "%s\n" "$1" > "$2"' _ "$1" "$W/rt-control" || { echo "rt-server took no command"; return 1; }
    local i
    for i in $(seq $(( ${3:-5} * 5 ))); do
        tail -n +"$(( m + 1 ))" "$W/rt-server.log" | grep -aqE "$2" && return 0
        sleep 0.2
    done
    echo "rt-server didn't answer '$1' with /$2/"
    return 1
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
