# Shared by the smoke scripts that check input on FreeRDP's Sample server (input-smoke,
# and launcher-smoke's R7 and U10), sourced after headless-sway.sh and sample-server.sh:
# the server's log read as the events it got (tests/smoke/serverlog.py), and a keyboard
# and a pointer that stay. Set W and ROOT first.

# The server's own lines (the events it got, the desktop asked for, an automatic sign-in)
# are at debug level: start it with this in WLOG_FILTER. Its microphone channel's too.
SAMPLE_WLOG=${SAMPLE_WLOG:-com.freerdp.server.sample:DEBUG,com.freerdp.channels.audin.server:DEBUG}

# server_mark: the server log's length now; what comes after is since the mark.
# (SERVER_LOG: another server's log.)
server_mark() { wc -l < "${SERVER_LOG:-$W/server.log}"; }
# sevents MARK ARG...: the server's events since MARK (serverlog.py events ARG...).
sevents() { python3 "$ROOT/tests/smoke/serverlog.py" "${SERVER_LOG:-$W/server.log}" "$1" events "${@:2}"; }
# sheld MARK: what is still down on the server (printed; status 1 if anything).
sheld() { python3 "$ROOT/tests/smoke/serverlog.py" "${SERVER_LOG:-$W/server.log}" "$1" held; }
# settled SECS COMMAND...: COMMAND again every 0.2 s until it holds or SECS have passed;
# its last status. vk and vp return once the compositor has the input: the session and
# the server may still be passing the last of it on (later on a slow machine).
settled() {
    local n=$(( $1 * 5 ))
    shift
    for _ in $(seq "$n"); do "$@" && return 0; sleep 0.2; done
    "$@"
}
# events_are WANT MARK ARG...: the server's events since MARK (sevents MARK ARG...), put
# in $W/got, are WANT's lines.
events_are() {
    local want=$1
    shift
    sevents "$@" > "$W/got"
    cmp -s "$want" "$W/got"
}
# server_debug: does the server log at debug level? (Each connection says so.)
server_debug() { grep -aq "Client requested desktop" "$W/server.log"; }

# A desktop's keyboard and pointer stay; vk's and vp's come and go with each run, and
# sway answers each keyboard that comes or goes by sending the window its focus again
# (leave, enter: a focus-in at the server; and leaving ends a locked pointer), and a
# seat with no pointer left takes the clients' pointer away.
#
# kb_start: one keyboard for the run (vk reading its steps from a pipe); its locks (vk's
# l) are its own and stay. kb STEP...: vk's steps on it, done when it returns (status 1
# for a step vk refuses). kb_stop: it goes.
kb_start() {
    coproc KBP { exec timeout 1800 "$W/vk" m0 s100 w; }
    KB_PID=$KBP_PID
    # Copies of its pipes, the coproc's own closed: bash forgets those when vk ends.
    exec {KB_IN}>&"${KBP[1]}" {KB_OUT}<&"${KBP[0]}"
    eval "exec ${KBP[1]}>&- ${KBP[0]}<&-"
    local r
    read -r -t 20 -u "$KB_OUT" r && [ "$r" = wait ]
}
kb() {
    local r
    # In a subshell: a keyboard that ended must not take the script with it (SIGPIPE).
    ( echo "$*" >&"$KB_IN" ) 2> /dev/null || return 1
    read -r -t 120 -u "$KB_OUT" r && [ "$r" = wait ]
}
kb_stop() {
    [ -n "${KB_PID:-}" ] || return 0
    exec {KB_IN}>&- {KB_OUT}<&- 2> /dev/null
    kill "$KB_PID" 2> /dev/null
    wait "$KB_PID" 2> /dev/null
    KB_PID=
}
# keep_pointer: a pointer that stays (vp waiting); drop_pointer ends it.
keep_pointer() {
    timeout 1800 "$W/vp" "$SWAY_W" "$SWAY_H" s1790000 > /dev/null 2>&1 < /dev/null &
    KEEP_VP=$!
    sleep 0.3
}
drop_pointer() { [ -n "${KEEP_VP:-}" ] && kill "$KEEP_VP" 2> /dev/null; KEEP_VP=; }

# server_debug_on: the server started again with SAMPLE_WLOG in WLOG_FILTER, unless it
# logs at debug level already (launcher-smoke's isn't). Its certificate is new: before a
# case puts it in its folders. Its log starts again.
server_debug_on() {
    server_debug && return 0
    smoke_stop_server
    for _ in $(seq 50); do (exec 3<>"/dev/tcp/127.0.0.1/$SAMPLE_PORT") 2> /dev/null || break; sleep 0.1; done
    WLOG_FILTER=$SAMPLE_WLOG smoke_start_server
}
