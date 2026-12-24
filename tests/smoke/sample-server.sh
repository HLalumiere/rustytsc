# Shared by the smoke scripts that connect (session-smoke, launcher-smoke, shortcut-smoke),
# sourced after headless-sway.sh: FreeRDP's Sample server on this machine, as the live
# test runner starts it (crates/livetest/src/testserver.rs), with a certificate made for
# the run. Set W (the script's scratch folder) and ROOT first. Needs openssl, and the
# server built (scripts/test-server.sh --build-only, which this calls the first time).

# Each script has a port of its own (scripts/smoke.sh --check sees to it), and none the
# live runner's 33890: smoke scripts run side by side, and beside a live run.
: "${SAMPLE_PORT:?set SAMPLE_PORT (a port for this script alone) before sourcing sample-server.sh}"
SAMPLE_HOST=127.0.0.1:$SAMPLE_PORT
# The server takes any account; these are the runner's.
SAMPLE_USER=rustytsc-test
SAMPLE_PASSWORD=test-server

# smoke_build_server: build it if it isn't (minutes, the first time), and see that it is
# this checkout's FreeRDP (at once): before a script starts its watchdog, so the build
# doesn't eat the test's time.
smoke_build_server() {
    [ -x "$HOME/.cache/rustytsc/test-server/rustytsc-loopback/sfreerdp-server" ] \
        || echo "building the test server (once; see $W/server-build.log)"
    bash "$ROOT/scripts/test-server.sh" --build-only > "$W/server-build.log" 2>&1 \
        || { echo "no test server: $(tail -1 "$W/server-build.log") (see $W/server-build.log)"; return 2; }
}

# Start it; sets SAMPLE_FP (sha256:aa:bb:…, for --cert-fingerprint) and SAMPLE_PID
# (timeout's, which passes a TERM on), and writes the certificate to $W/server.crt. Its
# output goes to $W/server.log. It runs SAMPLE_LIFETIME seconds at most: by default a
# minute over the longest watchdog (launcher- and outputs-smoke's 10 minutes), so a run
# killed with no cleanup (KILL) doesn't keep the port; an hour when the script was given
# --keep (its KEEP).
smoke_start_server() {
    # The copy that listens on 127.0.0.1 only (scripts/test-server.sh builds it).
    local server=$HOME/.cache/rustytsc/test-server/rustytsc-loopback/sfreerdp-server
    local life=${SAMPLE_LIFETIME:-660}
    [ "${KEEP:-}" = --keep ] && life=${SAMPLE_LIFETIME:-3600}
    smoke_build_server || return 2
    if (exec 3<>"/dev/tcp/127.0.0.1/$SAMPLE_PORT") 2> /dev/null; then
        echo "port $SAMPLE_PORT is in use (another test server?)"
        return 2
    fi
    openssl req -x509 -newkey rsa:2048 -nodes -keyout "$W/server.key" -out "$W/server.crt" -days 2 \
        -subj /CN=127.0.0.1 -addext subjectAltName=IP:127.0.0.1 2> /dev/null || { echo "openssl failed"; return 2; }
    SAMPLE_FP=sha256:$(openssl x509 -in "$W/server.crt" -noout -fingerprint -sha256 | sed 's/.*=//' | tr 'A-F' 'a-f')
    # It loads its test icon from its own folder, and ends a connection without it. Its log
    # goes through stdio: line-buffered, so the lines come in order and at once.
    (cd "$ROOT/vendor/FreeRDP/server/Sample" && exec timeout "$life" stdbuf -oL -eL "$server" --port="$SAMPLE_PORT" --cert="$W/server.crt" --key="$W/server.key") \
        > "$W/server.log" 2>&1 < /dev/null &
    SAMPLE_PID=$!
    for _ in $(seq 100); do
        (exec 3<>"/dev/tcp/127.0.0.1/$SAMPLE_PORT") 2> /dev/null && return 0
        sleep 0.1
    done
    echo "the test server didn't start (see $W/server.log)"
    return 2
}

smoke_stop_server() {
    [ -n "${SAMPLE_PID:-}" ] && kill "$SAMPLE_PID" 2> /dev/null
    SAMPLE_PID=
}

# smoke_trust_server CONFIG_DIR: put the certificate in FreeRDP's store in that config
# folder (XDG_CONFIG_HOME), where the app's sessions find it: no certificate question.
smoke_trust_server() {
    mkdir -p "$1/freerdp/server" && cp "$W/server.crt" "$1/freerdp/server/127.0.0.1_$SAMPLE_PORT.pem"
}

# smoke_rdp FILE [LINE...]: a connection file for the server, with the lines given added.
smoke_rdp() {
    local f=$1
    shift
    { printf 'full address:s:%s\r\nusername:s:%s\r\n' "$SAMPLE_HOST" "$SAMPLE_USER"; [ $# = 0 ] || printf '%s\r\n' "$@"; } > "$f"
}

# smoke_wait FILE PATTERN [SECONDS]: wait until the file has a line matching it (grep -E).
smoke_wait() {
    local i
    for i in $(seq $(( ${3:-30} * 10 ))); do
        grep -aqE "$2" "$1" 2> /dev/null && return 0
        sleep 0.1
    done
    return 1
}
