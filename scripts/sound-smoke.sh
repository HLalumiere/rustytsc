#!/usr/bin/env bash
# Smoke test for remote sound, without a remote computer: rustytsc-session against
# rt-server (tests/smoke/rt-server.sh), our own test server, whose sound module
# (tests/testserver/rt-sound.c) offers 16-bit PCM formats, plays a stream of 20 ms blocks
# on command (a 440 Hz tone, or all-zero samples) and logs the client's formats, the
# format played and the client's confirms with their delay. It is checked from the
# session's log (--debug=audio, and the statistics' Audio line every 5 s with --stats
# --debug=stats), the server's log, and, where the run has its own PipeWire (headless-env's
# smoke-sink: CI), a recording of what reached the sink (pw-record, else parec), read by
# tests/smoke/tone.py (a 440 Hz Goertzel per 50 ms block: the tone there, steady, no gap).
# These are the live cases (tests/live/cases.toml) it stands in for:
#   G1   our backend plays ("Loaded rustytsc backend for rdpsnd", never FreeRDP's pulse
#        one); nothing opens before the server plays; "audio: the server sends
#        WAVE_FORMAT_PCM, 44100 Hz, ..." and the player's "buffer up to 150 ms" line;
#        the overlay's Audio line (the format, a buffer of 150 ms, 0 underruns); every
#        block confirmed twice and played: none confirmed with no delay, the delay that
#        of a buffer (a session with no sound server is the control: FreeRDP confirms
#        its blocks too, with no delay); a server's pause runs it dry (an underrun and a
#        gap: the controls for the checks that say none); a change of format (48 kHz)
#        reopens it; the server's Close reaches the client's rdpsnd ("Closing device",
#        its debug line); a stop and a restart once the buffer ran dry keep the player,
#        play again, and count no underrun (rdpsnd never passes the Close on to our
#        backend: the session notes it on the channel, issue #26); the server's time
#        played matches the clock. With PipeWire: the tone heard steady at the sink,
#        silence heard as none;
#   G3   --audio-latency=400: "buffer up to 400 ms", the overlay's buffer at 400 ms first
#        and lower later, the server's delay that high at first (150 ms more than G1's),
#        no underrun (and no gap heard as it comes down, with PipeWire);
#   G5   long playback (90 s, SMOKE_SOAK=600 for ten minutes, as CI's `long_sound`) with the server's
#        clock 0.3 % fast and 0.3 % slow in turn (SMOKE_SOAK_PERIOD, 30 s each): no
#        underrun, no overflow, the client's drift correction following the server's
#        clock (the fast turns' average against the slow ones'), every block played (none
#        dropped by FreeRDP's client); after the first minute the buffer's target down
#        from 150 ms (100 at most), nothing cut to catch up, the delay steady (and the
#        tone steady at the end, with PipeWire);
#   G4   --audio-backend=freerdp: "Loaded pulse backend for rdpsnd", never ours; it plays
#        (the tone heard, every block confirmed, a tenth at most with no delay while
#        PulseAudio has no timing yet); the overlay says not playing. Only with
#        the run's own sound server (pipewire-pulse): FreeRDP's backend would otherwise
#        play to the desktop's;
#   R9   review finding 12: PULSE_SERVER set (as in the Flatpak) doesn't turn off a
#        PipeWire whose sink plays the stream (the review's check: its proposed fix was
#        wrong there). A PipeWire with no sink (a second of the run's own, with no session
#        manager) doesn't win over a working PulseAudio: through PulseAudio, heard. And
#        with no PulseAudio at first: the unlinked PipeWire stream is kept ("through
#        PipeWire", nothing heard) until PulseAudio answers, then PulseAudio, heard
#        (finding 12's follow-up, b5a58de). Then finding 30: the PulseAudio server
#        restarted mid-session, the player is reopened and heard again. PipeWire only.
#   V31  a VNC server's sound (QEMU's audio), against the strict RFB test server playing
#        a tone as QEMU's display does (crates/rfb/examples/soundserver.rs, 127.0.0.1:33909,
#        TONE_PORT): the server says it has sound and is asked for it, 48 kHz stereo; the
#        player's line and the overlay's Audio line as RDP's; 20 s with no underrun, the
#        stream's end included; --audio-latency reaches it; "Remote audio: Do not play"
#        asks for none, and the server never hears that we take sound; the strict server
#        finds nothing wrong in what the sessions sent. With PipeWire: the tone heard
#        steady at the sink. What stays live: QEMU itself (no QEMU here).
# What stays live: the sound as a person hears it (crackle, its sync with the video), a
# real sound card's clock and the overlay as drawn; FreeRDP's own pulse backend locally
# (no sound server of the run's own here); a PipeWire stream that dies with its server
# (finding 30's PipeWire half: restarting the run's PipeWire would take its sink).
#
# Usage: scripts/sound-smoke.sh [--keep]
#   CASES="G1 G5" runs only those. It runs itself inside tests/smoke/headless-env.sh (its
#   PipeWire, where installed, is the sound server). Build first: scripts/cargo.sh build
#   -p rustytsc-session; rt-server builds itself. Logs and recordings in /tmp/rt-sound
#   (SMOKE_DIR), the server on 127.0.0.1:33894 (RT_PORT). Without the run's own PipeWire
#   (WSL: PULSE_SERVER is WSLg's), the server sends only zeros and nothing is recorded:
#   the protocol, the player and its figures are still checked, playing silence; the
#   checks that need PipeWire are skipped, or fail where SMOKE_REQUIRE_PIPEWIRE is set
#   (CI). G5 plays SMOKE_SOAK seconds (90; 600 for ten minutes, as CI's `long_sound`) in turns of
#   SMOKE_SOAK_PERIOD (30): a turn much longer than 70 s takes the server's clock so far
#   ahead that FreeRDP's client drops blocks (the control for that check).
#   Interrupted (INT, TERM, a hangup), past 6 minutes (plus the soak), or ended
#   early by an error, it stops the sessions, the recorders, the server, the PipeWire
#   and PulseAudio servers it started, and sway.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-sound}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
SOAK=${SMOKE_SOAK:-90}
SOAK_PERIOD=${SMOKE_SOAK_PERIOD:-30}
# G5's steady state: after this many seconds (the buffer's target comes down from 150 ms,
# and is chosen from the last 20 s of the feed's dips: it may still move a little in the
# first minute). Then its target at most G5_TARGET_MOST ms (it reads 55 to 84), and
# nothing cut to catch up.
G5_SETTLE=60
G5_TARGET_MOST=100
source "$ROOT/tests/smoke/headless-sway.sh"
RT_PORT=${RT_PORT:-33894}
TONE_PORT=${TONE_PORT:-33909}
TONE_PASSWORD=smoke123
source "$ROOT/tests/smoke/rt-server.sh"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
skip() { echo "SKIP: $*"; }
# required WHAT WHY: a SKIP, or that FAIL where SMOKE_REQUIRE_PIPEWIRE says the machine
# has the run's own PipeWire (CI).
required() {
    if [ -n "${SMOKE_REQUIRE_PIPEWIRE:-}" ]; then fail "$1: $2, where SMOKE_REQUIRE_PIPEWIRE requires it"; else skip "$1 ($2)"; fi
}
run() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }
section() { echo "--- $1 (at ${SECONDS} s)"; }

[ -x "$BIN/rustytsc-session" ] || { echo "$BIN/rustytsc-session is missing: scripts/cargo.sh build -p rustytsc-session"; exit 2; }
for tool in swaymsg python3 openssl gcc stdbuf; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done
[[ "$SOAK" =~ ^[0-9]+$ ]] && [ "$SOAK" -ge 20 ] || { echo "SMOKE_SOAK is seconds, 20 or more"; exit 2; }
[[ "$SOAK_PERIOD" =~ ^[0-9]+$ ]] && [ "$SOAK_PERIOD" -ge 10 ] || { echo "SMOKE_SOAK_PERIOD is seconds, 10 or more"; exit 2; }

# Only this run's sessions and recorders (see smoke_kill), the servers it started, sway.
# Once: the signal traps run it, then the exit trap again.
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "^$BIN/rustytsc-session "
    smoke_kill TERM "^(timeout -s INT [0-9]+ )?(pw-record|parec) "
    [ -n "${BARE:-}" ] && kill "$BARE" 2> /dev/null
    [ -n "${TONE_PID:-}" ] && kill "$TONE_PID" 2> /dev/null
    [ -n "${PULSE2:-}" ] && kill "$PULSE2" 2> /dev/null
    rt_stop_server
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the sessions, the server and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }

# --- The sound servers ----------------------------------------------------------------------
# The run's own PipeWire (headless-env's: its sockets in the run's runtime folder, its
# null sink smoke-sink the default): only then may the server play a tone, and only then
# is what reaches the sink recorded. Its PulseAudio side (pipewire-pulse) for G4 and R9.
# Without it, any sound server is the desktop's (WSLg's PULSE_SERVER): it gets silence.
PRIVATE_PW=
PRIVATE_PULSE=
if [ -z "${PULSE_SERVER:-}" ] && [ "${PULSE_SINK:-}" = smoke-sink ] && command -v pipewire > /dev/null \
    && [ -S "${XDG_RUNTIME_DIR:-/nonexistent}/pipewire-0" ]; then
    PRIVATE_PW=1
    [ -S "$XDG_RUNTIME_DIR/pulse/native" ] && pactl list short sinks 2> /dev/null | grep -qw smoke-sink && PRIVATE_PULSE=1
fi
SOUND=
pactl info > /dev/null 2>&1 && SOUND=1
[ -n "$PRIVATE_PW" ] && SOUND=1
RECORDER=
if [ -n "$PRIVATE_PW" ]; then
    if command -v pw-record > /dev/null; then RECORDER=pw-record
    elif command -v parec > /dev/null && [ -n "$PRIVATE_PULSE" ]; then RECORDER=parec
    fi
fi
if [ -n "$PRIVATE_PW" ]; then
    echo "sound: the run's own PipeWire (smoke-sink), a tone; recorder: ${RECORDER:-none}"
elif [ -n "$SOUND" ]; then
    echo "sound: the desktop's sound server (PULSE_SERVER=${PULSE_SERVER:-unset}): silence only, nothing recorded"
else
    echo "sound: no sound server: the player can't open"
fi

# The tone check itself, on made-up recordings: each verdict can go both ways.
if out=$(python3 "$ROOT/tests/smoke/tone.py" --self-test 2>&1); then
    pass "tone.py: a steady tone, a 300 ms hole, a late start, an early end, silence, noise and clicks are told apart"
else
    fail "tone.py's self-test: $(grep -v '^ok' <<< "$out" | head -3 | tr '\n' ';')"
fi

rt_build_server || exit 2
smoke_start_sway < /dev/null || { stop; exit 2; }
SECS=$(( 360 + SOAK ))
RT_LIFETIME=$(( SECS + 60 ))
[ "$KEEP" = --keep ] && RT_LIFETIME=$(( SECS + 3600 ))
# A tone only where it can only reach the run's own sink.
rt_start_server ${PRIVATE_PW:+--sound-tone} || { stop; exit 2; }
smoke_watchdog "$SECS"
rt_rdp "$W/rt.rdp"

# --- Helpers -----------------------------------------------------------------------------

mark() { wc -l < "$1"; }
since() { tail -n +"$(( $2 + 1 ))" "$1"; }
# The server's lines since the case's session started; srv_grep RE: one matches.
srv() { since "$W/rt-server.log" "$SERVER_MARK"; }
srv_grep() { srv | grep -aqE -- "$1"; }
has() { grep -aqF -- "$1" "$LOG"; }
has_re() { grep -aqE -- "$1" "$LOG"; }
# wait_log RE SECS [MARK]: the session's log has a line matching (grep -E) after MARK.
wait_log() {
    local i
    for i in $(seq $(( $2 * 5 ))); do since "$LOG" "${3:-0}" | grep -aqE -- "$1" && return 0; sleep 0.2; done
    return 1
}
# wait_srv RE SECS [MARK]: the server's log has one since the session's start (or after
# its line MARK).
wait_srv() {
    local i
    for i in $(seq $(( $2 * 5 ))); do
        since "$W/rt-server.log" "${3:-$SERVER_MARK}" | grep -aqE -- "$1" && return 0
        sleep 0.2
    done
    return 1
}
# expect WHAT COMMAND...: pass when it succeeds.
expect() {
    local what=$1
    shift
    if "$@"; then pass "$what"; else fail "$what"; fi
}
not() { ! "$@"; }
now_ms() { echo $(( $(date +%s%N) / 1000000 )); }

# The session's windows, one a line (their pids).
wins() {
    swaymsg -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("app_id") == sys.argv[1]:
        print(n.get("pid"))
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))' "$APP_ID"
}

# start_session NAME [VAR=VALUE...] [-- ARGS...]: a session on rt-server, with the overlay
# open (its lines every 5 s) and audio's debug lines; its captures (--debug=audio's WAV
# files) in $W. Signed in, its window up and the client's formats at the server: sets
# SPID, LOG, SERVER_MARK and CONN (the server's connection number). VAR=VALUE: the
# session's environment.
start_session() {
    local name=$1 envs=()
    shift
    while [ $# -gt 0 ] && [ "$1" != -- ]; do envs+=("$1"); shift; done
    [ "${1:-}" = -- ] && shift
    CASE=$name
    LOG=$W/$name.log
    SERVER_MARK=$(mark "$W/rt-server.log")
    CONN=
    env TMPDIR="$W" "${envs[@]}" setsid timeout $(( SOAK + 240 )) "$BIN/rustytsc-session" "$W/rt.rdp" \
        --trust-file --cert-fingerprint="$RT_FP" --credentials-fd=9 /w:1024 /h:768 --stats --debug=stats,audio "$@" \
        9< <(printf '%s\n%s\n' "$RT_USER" "$RT_PASSWORD") < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    if ! wait_log "signed in to the remote computer|^Connection failed|panicked" 40 || ! has "signed in to the remote computer"; then
        fail "$name: no sign-in"
        tail -5 "$LOG"
        stop_session
        return 1
    fi
    local i
    for i in $(seq 50); do [ "$(wins | wc -l)" = 1 ] && break; sleep 0.2; done
    [ "$(wins | wc -l)" = 1 ] || { fail "$name: no window"; stop_session; return 1; }
    if ! wait_srv "^rt-server: connection [0-9]+: sound: client version " 10; then
        fail "$name: the client's sound formats never reached the server ($(srv | grep -a 'sound:' | tail -2 | tr '\n' ';'))"
        stop_session
        return 1
    fi
    CONN=$(srv | grep -aoE '^rt-server: connection [0-9]+: sound: client version ' | tail -1 | grep -oE '[0-9]+' | head -1)
}
stop_session() {
    smoke_kill TERM "^$BIN/rustytsc-session " && sleep 1
    smoke_kill KILL "^$BIN/rustytsc-session "
    wait "$SPID" 2> /dev/null
}
# gone STATUS HOW: the session ends within 10 s, with that status.
gone() {
    local i rc
    for i in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
    if kill -0 "$SPID" 2> /dev/null; then
        fail "$CASE: still running 10 s after $2"
        stop_session
        return 1
    fi
    wait "$SPID"; rc=$?
    [ "$rc" = "$1" ] && pass "$CASE: ended after $2 (exit $rc)" || fail "$CASE: exit $rc after $2, not $1"
}
end_session() {
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
    gone 0 "closing the window"
    expect "$CASE: the server counted what it played ('N ms played in all')" \
        wait_srv "^rt-server: connection $CONN: sound: [0-9]+ ms played in all$" 5
    # rt-server's own player kept time: a stall of its own (a loaded machine) would read
    # as the client's underrun or drift.
    local late
    late=$(srv | grep -aE "^rt-server: connection $CONN: sound: [0-9]+ ms late: " | head -1)
    [ -z "$late" ] && pass "$CASE: rt-server's player kept its clock (no 'N ms late: the clock starts again')" \
        || fail "$CASE: rt-server's player stalled, the checks above may blame the client for it ('${late#*sound: }')"
}
no_panic() { has "panicked" && fail "$CASE: a panic ($(grep -a -m1 panicked "$LOG"))" || pass "$CASE: no panic"; }
# snd COMMAND ANSWER: a sound command for the session's connection, answered by its line
# "connection N: sound: ANSWER" (grep -E).
snd() { rt_command "sound $1" "^rt-server: connection $CONN: sound: $2" 5 > /dev/null || { fail "$CASE: rt-server didn't answer 'sound $1'"; return 1; }; }

# The overlay's Audio lines after line MARK, one a line: "LINE FILL TARGET DEVICE DRIFT%
# UNDERRUNS OVERFLOWS TRIMMED", or "LINE off" for "not playing".
cat > "$W/audio-stats.py" <<'PY'
import re, sys
pat = re.compile(r"^stats: Audio +[0-9.]+ kHz [^,]*, buffer (\d+) of (\d+) ms \+ (\d+) ms device"
                 r"(?:.*?, (\d+) ms cut to catch up)?.*, drift ([+-][0-9.]+)%, (\d+) underrun\(s\)(?:, (\d+) overflow\(s\))?")
for n, l in enumerate(open(sys.argv[1], errors="replace"), 1):
    if n <= int(sys.argv[2]) or not l.startswith("stats: Audio"):
        continue
    if "not playing" in l:
        print(n, "off")
        continue
    m = pat.match(l)
    if m:
        fill, target, device, trimmed, drift, under, over = m.groups()
        print(n, fill, target, device, drift, under, over or 0, trimmed or 0)
    else:
        print(n, "unread")
PY
audio_stats() { python3 "$W/audio-stats.py" "$LOG" "${1:-0}"; }
# drift_mean "FROM TO FROM TO ...": the drift's average over the Audio lines in those
# stretches of the log (after FROM, up to TO), and how many: "PERCENT N" (nothing without
# one).
drift_mean() {
    audio_stats | awk -v r="$1" 'BEGIN { k = split(r, x, " ") }
        $2 != "off" && $2 != "unread" { for (i = 1; i < k; i += 2) if ($1 > x[i] && $1 <= x[i + 1]) { s += $5; n++ } }
        END { if (n) printf "%.2f %d\n", s / n, n }'
}
# has_since RE MARK: the session's log has a line matching after MARK.
has_since() { since "$LOG" "$2" | grep -aqE -- "$1"; }
# wait_stats N SECS [MARK]: at least N Audio lines (playing) after MARK.
wait_stats() {
    local i
    for i in $(seq $(( $2 * 5 ))); do [ "$(audio_stats "${3:-0}" | grep -cvE ' (off|unread)$')" -ge "$1" ] && return 0; sleep 0.2; done
    return 1
}

# The server's figures of a stream from one of its lines (a report or a summary):
# "PLAYED_MS BLOCKS CONFIRMS PLAYED_BLOCKS NO_DELAY".
figures() { sed -nE 's/.*played ([0-9]+) ms(,| in) ([0-9]+) blocks, ([0-9]+) confirms, ([0-9]+) blocks played, ([0-9]+) with no delay.*/\1 \3 \4 \5 \6/p' <<< "$1"; }
# The client's last delay in one of those lines (a report's "delay N ms", a summary's
# "last N ms"): nothing if none.
delay_of() { sed -nE 's/.*, delay ([0-9]+) ms \(since .*/\1/p; s/.*, delay first [0-9]+ ms, last ([0-9]+) ms, .*/\1/p' <<< "$1"; }
# played WHAT LINE MIN_DELAY [NO_DELAY_ALLOWED]: every block sent (more than 3) was
# confirmed twice (but the last few, on their way), and played: FreeRDP's client confirms
# a block it drops, or has no player for, all the same, but with no delay (rt-sound.c
# counts those). So: none of those (or that many at most), and the last delay at least
# MIN_DELAY ms (the player's buffer and device; 0 to 1 ms with nothing playing).
played() {
    local f ms b c p u d
    f=$(figures "$2")
    d=$(delay_of "$2")
    read -r ms b c p u <<< "$f"
    if [ -z "$f" ]; then
        fail "$1: no figures in '$2'"; return 1
    elif [ "$b" -le 3 ] || [ "$p" -lt $(( b - 3 )) ] || [ "$c" -lt $(( 2 * p )) ]; then
        fail "$1: not every block confirmed twice ($b sent, $p confirmed played, $c confirms)"; return 1
    elif [ "$u" -gt "${4:-0}" ] || [ -z "$d" ] || [ "$d" -lt "$3" ]; then
        fail "$1: $u of $p blocks confirmed with no delay (dropped by the client, or no player), the last delay ${d:-none} ms (at least $3 wanted)"; return 1
    else
        pass "$1: every block confirmed twice and played ($b sent, $c confirms, $u with no delay, the last delay $d ms)"
    fi
}

# Recordings of what reaches smoke-sink (the run's own: never a desktop's), 48 kHz stereo.
# record FILE SECS: in the foreground; record_bg FILE SECS: in the background (REC).
record() {
    case "$RECORDER" in
        pw-record) timeout -s INT "$2" pw-record --target smoke-sink -P '{ stream.capture.sink=true }' \
            --rate 48000 --channels 2 --format s16 "$1" >> "$W/record.log" 2>&1 ;;
        parec) timeout -s INT "$2" parec -d smoke-sink.monitor --file-format=wav --rate=48000 --channels=2 \
            --format=s16le "$1" >> "$W/record.log" 2>&1 ;;
    esac
    return 0
}
record_bg() { record "$@" & REC=$!; }
# heard WHAT FILE WANT [ARGS...]: tone.py's verdict on a recording (WANT steady, none or
# gap), its first 500 ms skipped (the recorder linking: past that, a "steady" tone must be
# there from the first block to the last; each recording starts a second or more into the
# sound).
heard() {
    local what=$1 file=$2 want=$3 out rc
    shift 3
    out=$(python3 "$ROOT/tests/smoke/tone.py" "$file" --want "$want" --skip-ms 500 "$@" 2>&1); rc=$?
    case $rc in
        0) pass "$what ($out)" ;;
        1) fail "$what ($out)" ;;
        *) fail "$what: no recording ($out; see $W/record.log)" ;;
    esac
}
# can_hear WHAT: whether recordings are made; if not, says why (a SKIP, or a FAIL on CI).
can_hear() {
    [ -n "$RECORDER" ] && return 0
    if [ -z "$PRIVATE_PW" ]; then
        required "$1" "no PipeWire of the run's own (smoke-sink): nothing is played aloud, nothing recorded"
    else
        required "$1" "no pw-record or parec to record smoke-sink"
    fi
    return 1
}
# player WHAT: whether a sound server is there for the session's player.
player() {
    [ -n "$SOUND" ] && return 0
    required "$1" "no sound server at all (pactl info fails): the player can't open"
    return 1
}
# FreeRDP's rdpsnd channel at debug level (WLOG_FILTER): its "Closing device" (or "Device
# already closed") is the client's only line for the server's Close PDU.
RDPSND_DEBUG=com.freerdp.channels.rdpsnd.client:DEBUG
CLOSE_RE='(Closing device|Device already closed)$'
# The tone (with PipeWire) or silence: what the server plays.
SOUND_KIND=silence
[ -n "$PRIVATE_PW" ] && SOUND_KIND="a 440 Hz tone"
# The player line: "audio: RATE Hz, CH channel(s), buffer up to MS ms, through OUTPUT".
player_line() { grep -aE "^audio: $1 Hz, $2 channel\(s\), buffer up to $3 ms, through " "$LOG"; }

# --- G1: playback ------------------------------------------------------------------------
case_G1() {
    # FreeRDP's rdpsnd says when the server's Close comes ("Closing device", debug).
    start_session g1 WLOG_FILTER="$RDPSND_DEBUG" || return
    expect "G1: our backend loads ('Loaded rustytsc backend for rdpsnd')" has "Loaded rustytsc backend for rdpsnd"
    expect "G1: FreeRDP's pulse backend doesn't ('Loaded pulse backend for rdpsnd')" not has "Loaded pulse backend for rdpsnd"
    expect "G1: the client takes the server's PCM formats, 44.1 and 48 kHz stereo first" \
        srv_grep "^rt-server: connection $CONN: sound: client version [0-9]+, 4 formats: 0 WAVE_FORMAT_PCM 44100 Hz 2 ch 16 bit; 1 WAVE_FORMAT_PCM 48000 Hz 2 ch 16 bit; "
    sleep 1
    expect "G1: nothing opens before the server plays (no 'audio: the server sends')" not has "audio: the server sends"
    local m t0 t1 line ms
    m=$(mark "$LOG")
    snd start "start$" || { stop_session; return; }
    t0=$(now_ms)
    expect "G1: the server plays its first format, 44.1 kHz stereo ($SOUND_KIND)" \
        wait_srv "^rt-server: connection $CONN: sound: playing format 0 \(WAVE_FORMAT_PCM 44100 Hz 2 ch 16 bit\), " 5
    expect "G1: 'audio: the server sends WAVE_FORMAT_PCM, 44100 Hz, 2 channel(s), 1411 kbit/s'" \
        wait_log "^audio: the server sends WAVE_FORMAT_PCM, 44100 Hz, 2 channel\(s\), 1411 kbit/s$" 5 "$m"
    if player "G1: the player"; then
        if wait_log "^audio: 44100 Hz, 2 channel\(s\), buffer up to 150 ms, through " 8 "$m"; then
            pass "G1: '$(player_line 44100 2 150 | head -1)'"
            if [ -n "$PRIVATE_PW" ]; then
                expect "G1: through PipeWire (the run's own: its sink plays the stream)" \
                    has "audio: 44100 Hz, 2 channel(s), buffer up to 150 ms, through PipeWire"
            fi
        else
            fail "G1: no player line ($(grep -a '^audio: ' "$LOG" | tail -3 | tr '\n' ';'))"
        fi
        # The overlay: its first Audio line once playing.
        if wait_stats 1 12 "$m"; then
            line=$(audio_stats "$m" | grep -vE ' (off|unread)$' | head -1)
            read -r _ fill target _ _ under _ <<< "$line"
            [ "$target" = 150 ] && [ "$under" = 0 ] \
                && pass "G1: the overlay's Audio line: 44.1 kHz stereo, buffer $fill of 150 ms, 0 underruns" \
                || fail "G1: the overlay's Audio line: $(sed -n "${line%% *}p" "$LOG")"
            G1_FIRST_TARGET=$target
            expect "G1: every Audio line read (none in another form)" not grep -q ' unread$' <(audio_stats "$m")
        else
            fail "G1: no Audio line in the overlay ($(audio_stats "$m" | tail -2 | tr '\n' ';'))"
        fi
    fi
    # The tone heard, steady (PipeWire); and silence heard as none (the control).
    if can_hear "G1: the tone at the sink"; then
        record "$W/g1-tone.wav" 4
        heard "G1: the 440 Hz tone reaches smoke-sink, steady" "$W/g1-tone.wav" steady --tolerance-ms 50
        snd silence "silence$"
        sleep 1
        record "$W/g1-silence.wav" 2
        heard "G1 (control): silence from the server is heard as none" "$W/g1-silence.wav" none
        snd tone "tone$"
        sleep 1
    fi
    snd status "status: " && sleep 0.5
    line=$(srv | grep -aE "^rt-server: connection $CONN: sound: status: " | tail -1)
    if [ -n "$SOUND" ]; then
        # A 150 ms buffer, filled: the delay well above the 0 to 1 ms of a client playing
        # nothing (the control, with no sound server, is at the end). At least 50 ms: the
        # buffer lowers its target on a steady feed, and CI saw 94 to 111 ms.
        played "G1" "$line" 50
        G1_DELAY=$(delay_of "$line")
    fi

    # The control for every "no underrun" and "no gap": the server stops sending for 400 ms
    # (no Close), longer than the buffer holds. The client runs dry: an underrun, and with
    # PipeWire a gap heard.
    if player "G1: the pause"; then
        m=$(mark "$LOG")
        [ -n "$RECORDER" ] && record_bg "$W/g1-pause.wav" 3
        sleep 0.8
        snd "pause 400" "pause 400 ms$"
        expect "G1 (control): a 400 ms pause runs the buffer dry: an underrun ('1 underrun(s)')" \
            wait_log "^audio: [0-9]+ ms: [a-z]+, buffer .* 1 underrun\(s\)" 5 "$m"
        if [ -n "${REC:-}" ]; then
            wait "$REC"; REC=
            heard "G1 (control): the pause is heard as a gap" "$W/g1-pause.wav" gap --gap-ms 150
        fi
        expect "G1 (control): the overlay counts it" wait_log "^stats: Audio .* 1 underrun\(s\)" 8 "$m"
    fi

    # Another format: Close, then 48 kHz; the client reopens its player for it.
    expect "G1 (control): no Close before the server sends one (no '${CLOSE_RE%$}')" not has_re "$CLOSE_RE"
    m=$(mark "$LOG")
    snd "format 1" "format 1$"
    expect "G1: the server stops the stream for the new format" \
        wait_srv "^rt-server: connection $CONN: sound: stopped for another format: played [0-9]+ ms " 5
    expect "G1: and plays 48 kHz stereo" wait_srv "^rt-server: connection $CONN: sound: playing format 1 \(WAVE_FORMAT_PCM 48000 Hz 2 ch 16 bit\)" 5
    t0=$(now_ms)
    expect "G1: its Close reaches the client's rdpsnd ('Closing device')" wait_log "$CLOSE_RE" 5 "$m"
    expect "G1: 'audio: the server sends WAVE_FORMAT_PCM, 48000 Hz, 2 channel(s), 1536 kbit/s'" \
        wait_log "^audio: the server sends WAVE_FORMAT_PCM, 48000 Hz, 2 channel\(s\), 1536 kbit/s$" 5 "$m"
    if [ -n "$SOUND" ]; then
        expect "G1: a player for 48 kHz ('audio: 48000 Hz, 2 channel(s), buffer up to 150 ms')" \
            wait_log "^audio: 48000 Hz, 2 channel\(s\), buffer up to 150 ms, through " 8 "$m"
    fi
    if [ -n "$RECORDER" ]; then
        sleep 1
        record "$W/g1-48k.wav" 3
        heard "G1: at 48 kHz, the tone steady" "$W/g1-48k.wav" steady --tolerance-ms 50
    fi
    sleep 4
    # Stop, and start again soon: the player stays (the same format), and its running dry
    # after the server's Close is the sound's end, not an underrun (the pause above is the
    # control: the same silence without a Close counts one). After the buffer ran dry (the
    # stop's last delay, buffer and device, and 250 ms), within a second of it: else no
    # underrun would be counted either way.
    local gap=550
    m=$(mark "$LOG")
    snd stop "stop$"
    t1=$(now_ms)
    if wait_srv "^rt-server: connection $CONN: sound: stopped: played [0-9]+ ms " 5; then
        line=$(srv | grep -aE "^rt-server: connection $CONN: sound: stopped: played " | tail -1)
        ms=$(figures "$line"); ms=${ms%% *}
        local wall=$(( t1 - t0 ))
        [ $(( ms > wall ? ms - wall : wall - ms )) -le $(( wall / 50 + 500 )) ] \
            && pass "G1: the server played as long as the clock says ($ms ms in $wall ms)" \
            || fail "G1: the server played $ms ms in $wall ms"
        [ -n "$SOUND" ] && played "G1 (48 kHz)" "$line" 50
        gap=$(delay_of "$line")
        gap=$(( ${gap:-300} + 250 > 900 ? 900 : ${gap:-300} + 250 ))
    else
        fail "G1: no stream summary at the stop"
    fi
    sleep "0.$(printf %03d "$gap")"
    local sm restarted=
    sm=$(mark "$W/rt-server.log")
    snd start "start$"
    # Its own line, after the start: the format change's is there already.
    if wait_srv "^rt-server: connection $CONN: sound: playing format 1 " 5 "$sm"; then
        pass "G1: playing again after the stop"
        local rm
        rm=$(mark "$LOG")
        sleep 7
        # Samples went, and the client played them, before the underruns are judged: with
        # none, nothing would be counted either way.
        snd status "status: " && sleep 0.5
        line=$(since "$W/rt-server.log" "$sm" | grep -aE "^rt-server: connection $CONN: sound: status: " | tail -1)
        if [ -n "$SOUND" ]; then
            played "G1 (after the restart)" "$line" 30 && restarted=1
            expect "G1: the client's player plays after the restart (an Audio line in the overlay, buffer filled)" \
                awk '$2 != "off" && $2 != "unread" && $2 > 0 { ok = 1 } END { exit !ok }' <(audio_stats "$rm")
        fi
    else
        fail "G1: not playing again after the stop ($(since "$W/rt-server.log" "$sm" | grep -a 'sound:' | tail -2 | tr '\n' ';'))"
        sleep 2
    fi
    # No wait: it came before the restart (a FAIL here makes the check below unfounded).
    expect "G1: the stop's Close reached the client's rdpsnd ('Closing device')" has_since "$CLOSE_RE" "$m"
    if [ -n "$restarted" ]; then
        local players
        players=$(player_line 48000 2 150 | wc -l)
        [ "$players" = 1 ] && pass "G1: the player is kept across the stop (one 48 kHz player line)" \
            || fail "G1: $players player lines for 48 kHz: reopened across a stop of the same format"
        # The 48 kHz player's count (0 before the stop), in the overlay and its own lines.
        local over_n own_n
        line=$(audio_stats "$m" | grep -vE ' (off|unread)$' | tail -1)
        read -r _ _ _ _ _ over_n _ <<< "$line"
        own_n=$(since "$LOG" "$m" | sed -nE 's/^audio: [0-9]+ ms: .* ([0-9]+) underrun\(s\).*/\1/p' | sort -n | tail -1)
        # FreeRDP's client doesn't pass the server's Close on to the device (its
        # rdpsnd_recv_close_pdu only logs, as checked above): the session notes it as the
        # channel's data comes in, and the player takes running dry after it for the
        # sound's end (issue #26).
        if [ "${over_n:-x}" = 0 ] && [ "${own_n:-0}" = 0 ]; then
            pass "G1: no underrun from the stop and the quick restart (overlay: 0)"
        else
            fail "G1: the stop and the restart: ${over_n:-no} underrun(s) in the overlay, ${own_n:-0} in the player's lines ($(sed -n "${line%% *}p" "$LOG" 2> /dev/null))"
        fi
    elif [ -n "$SOUND" ]; then
        fail "G1: the stop and the quick restart: no underrun judged, nothing played after the restart"
    fi
    end_session
    no_panic
}

# --- G3: the buffer up to 400 ms -------------------------------------------------------------
case_G3() {
    player "G3" || return
    start_session g3 -- --audio-latency=400 || return
    local m line first last
    m=$(mark "$LOG")
    snd start "start$" || { stop_session; return; }
    expect "G3: 'buffer up to 400 ms'" wait_log "^audio: 44100 Hz, 2 channel\(s\), buffer up to 400 ms, through " 8 "$m"
    [ -n "$RECORDER" ] && { sleep 2; record_bg "$W/g3.wav" 12; }
    if wait_stats 1 12 "$m"; then
        first=$(audio_stats "$m" | grep -vE ' (off|unread)$' | head -1)
        read -r _ _ target _ <<< "$first"
        # The control: G1's first line said 150 (when G1 runs).
        [ "$target" = 400 ] && pass "G3: the overlay's buffer starts at 400 ms (G1's at ${G1_FIRST_TARGET:-150})" \
            || fail "G3: the overlay's first Audio line: $(sed -n "${first%% *}p" "$LOG")"
    else
        fail "G3: no Audio line in the overlay"
    fi
    # The delay the client reports: the buffer's 400 ms and the device's, which a null sink
    # hardly adds to (CI: 403 here, G1's 113 with 150) and WSLg's adds about 180 (582, G1's
    # 328). So the buffer at least, less half a block: 390. The control is G1's with 150
    # (when G1 ran): 150 more at least, the larger of the two.
    local least=390
    [ -n "${G1_DELAY:-}" ] && [ $(( G1_DELAY + 150 )) -gt "$least" ] && least=$(( G1_DELAY + 150 ))
    local why="the 400 ms buffer less 10"
    [ -n "${G1_DELAY:-}" ] && why="G1's $G1_DELAY ms + 150, or the 400 ms buffer less 10"
    if wait_srv "^rt-server: connection $CONN: sound: playing: played " 8; then
        line=$(srv | grep -aE "^rt-server: connection $CONN: sound: playing: played " | head -1)
        local most=${line##* to }; most=${most%% ms*}
        [[ "$most" =~ ^[0-9]+$ ]] && [ "$most" -ge "$least" ] \
            && pass "G3: the server's delay reaches the buffer's 400 ms (${most} ms in the first 5 s, at least $least: $why)" \
            || fail "G3: the server's delay in the first 5 s, less than $least ms: '$line'"
    else
        fail "G3: no report from the server in 8 s"
    fi
    sleep 16
    last=$(audio_stats "$m" | grep -vE ' (off|unread)$' | tail -1)
    read -r _ fill target _ <<< "$last"
    [ -n "${target:-}" ] && [ "$target" -lt 400 ] \
        && pass "G3: then it comes down on a steady feed (buffer $fill of $target ms)" \
        || fail "G3: it didn't come down: $(sed -n "${last%% *}p" "$LOG" 2> /dev/null)"
    local bad
    bad=$(audio_stats "$m" | awk '$2 != "off" && $2 != "unread" && $6 != 0' | wc -l)
    [ "$bad" = 0 ] && pass "G3: no underrun as it comes down ($(audio_stats "$m" | grep -vcE ' (off|unread)$') Audio lines)" \
        || fail "G3: underruns as it comes down"
    if [ -n "${REC:-}" ]; then
        wait "$REC"; REC=
        heard "G3: no gap heard as it comes down" "$W/g3.wav" steady --tolerance-ms 50
    else
        can_hear "G3: no gap heard"
    fi
    end_session
    no_panic
}

# --- G5: long playback -------------------------------------------------------------------
# The server's clock 0.3 % fast and 0.3 % slow in turn, SMOKE_SOAK_PERIOD (30) s each: the
# client's drift correction follows it (the fast stretches' average against the slow
# ones', each stretch's first third left out), with no underrun or overflow, every block
# played, the delay steady, the buffer down from 150 ms and steady, nothing cut. Turns,
# not one long half each: FreeRDP's client drops blocks that come more than about 220 ms
# ahead of its own clock (rdpsnd_detect_overrun), and 0.3 % over a 5-minute half is 900 ms;
# a 30 s turn is 90 ms. (The drift is clamped at ±0.5 %: a check that it stays within
# would never fail.)
case_G5() {
    player "G5" || return
    start_session g5 || return
    local period=$SOAK_PERIOD
    [ "$period" -gt $(( SOAK / 2 )) ] && period=$(( SOAK / 2 ))
    local turns=$(( SOAK / period )) settle=$(( period / 3 )) k a b fast= slow= settled= srv_settled m t0 t1
    m=$(mark "$LOG")
    snd "skew 3000" "skew 3000 ppm$"
    snd start "start$" || { stop_session; return; }
    t0=$(now_ms)
    echo "G5: playing for $(( turns * period )) s, the server's clock 0.3 % fast and slow in turn, $period s each"
    for (( k = 0; k < turns; k++ )); do
        [ "$k" -gt 0 ] && snd "skew $(( k % 2 ? -3000 : 3000 ))" "skew -?3000 ppm$"
        sleep "$settle"
        a=$(mark "$LOG")
        if [ -n "$RECORDER" ] && [ "$k" = $(( turns - 1 )) ]; then
            record "$W/g5.wav" $(( period - settle ))
        else
            sleep $(( period - settle ))
        fi
        b=$(mark "$LOG")
        if [ $(( k % 2 )) = 0 ]; then fast+=" $a $b"; else slow+=" $a $b"; fi
        # The steady state, from G5_SETTLE s on (the first turns bring the buffer down
        # from 150 ms, cutting what is over).
        [ -z "$settled" ] && [ $(( (k + 1) * period )) -ge "$G5_SETTLE" ] && [ "$k" -lt $(( turns - 1 )) ] \
            && { settled=$b; srv_settled=$(mark "$W/rt-server.log"); }
    done
    snd stop "stop$"
    t1=$(now_ms)
    wait_srv "^rt-server: connection $CONN: sound: stopped: played " 5
    local stats under over n
    stats=$(audio_stats "$m" | grep -vE ' (off|unread)$')
    n=$(grep -c . <<< "$stats")
    under=$(awk '$6 != 0' <<< "$stats" | wc -l)
    over=$(awk '$7 != 0' <<< "$stats" | wc -l)
    [ "$n" -ge $(( turns * period / 5 - 2 )) ] && [ "$under" = 0 ] \
        && pass "G5: no underrun in $(( turns * period )) s ($n Audio lines; G1's pause shows one is counted)" \
        || fail "G5: $under of $n Audio lines with underruns (or too few lines: $n)"
    [ "$over" = 0 ] && pass "G5: no overflow" || fail "G5: overflows ($over lines)"
    # The drift's average over the fast turns and over the slow ones. Their difference,
    # not each sign: the sink's own clock adds its offset to both (WSLg's read up to
    # +0.36 % with the server's at 0). The server's swing is 0.6 %, the drift clamped at
    # ±0.5 %: at least 0.25 between them. With no skew they read -0.32 to +0.15 apart.
    local d1 n1 d2 n2
    read -r d1 n1 <<< "$(drift_mean "$fast")"
    read -r d2 n2 <<< "$(drift_mean "$slow")"
    if [ -n "${d1:-}" ] && [ -n "${d2:-}" ] && awk -v a="$d1" -v b="$d2" 'BEGIN { exit !(a - b >= 0.25) }'; then
        pass "G5: the client's drift follows the server's clock (${d1} % on average while 0.3 % fast, ${d2} % while 0.3 % slow; $n1 and $n2 lines)"
    else
        fail "G5: the drift doesn't follow the server's clock (${d1:-?} % while 0.3 % fast, ${d2:-?} % while 0.3 % slow: less than 0.25 apart; ${n1:-0} and ${n2:-0} lines)"
    fi
    # The steady state: the buffer's target where a steady feed brings it (40 ms the least;
    # the configured 150 the most it holds back), and no sound cut to catch up (the
    # overlay's "N ms cut to catch up": the player's own skips, when drift correction
    # doesn't keep up; FreeRDP's own drops are the blocks "with no delay", below).
    if [ -n "$settled" ]; then
        local after cut0 cut1 lo_t hi_t
        after=$(audio_stats "$settled" | grep -vE ' (off|unread)$')
        cut0=$(audio_stats "$m" | awk -v s="$settled" '$1 <= s && $2 != "off" && $2 != "unread" { c = $8 } END { print c + 0 }')
        cut1=$(awk '{ c = $8 } END { print c + 0 }' <<< "$after")
        read -r lo_t hi_t <<< "$(awk 'NR == 1 { lo = $3; hi = $3 } { if ($3 < lo) lo = $3; if ($3 > hi) hi = $3 } END { if (NR) print lo, hi }' <<< "$after")"
        [ -n "${hi_t:-}" ] && [ "$lo_t" -ge 40 ] && [ "$hi_t" -le "$G5_TARGET_MOST" ] \
            && pass "G5: the buffer down from 150 ms, steady after $G5_SETTLE s (target $lo_t to $hi_t ms)" \
            || fail "G5: the buffer's target after $G5_SETTLE s: ${lo_t:-?} to ${hi_t:-?} ms (40 to $G5_TARGET_MOST wanted)"
        [ "$cut1" = "$cut0" ] \
            && pass "G5: no sound cut to catch up after $G5_SETTLE s ($cut0 ms before, as the buffer came down)" \
            || fail "G5: $(( cut1 - cut0 )) ms cut to catch up after $G5_SETTLE s (the drift correction didn't keep up)"
    else
        skip "G5: the steady state: the buffer, the cuts, the delay (SMOKE_SOAK=$SOAK: no turn after the first $G5_SETTLE s)"
    fi
    local line ms wall=$(( t1 - t0 ))
    line=$(srv | grep -aE "^rt-server: connection $CONN: sound: stopped: played " | tail -1)
    # The buffer comes down to 40 ms or so: the delay at least 30.
    played "G5" "$line" 30
    ms=$(figures "$line"); ms=${ms%% *}
    [ -n "$ms" ] && [ $(( ms > wall ? ms - wall : wall - ms )) -le $(( wall / 100 + 500 )) ] \
        && pass "G5: $ms ms played in $wall ms (±0.3 % in turn)" || fail "G5: ${ms:-?} ms played in $wall ms"
    # The delay the client reports, in the steady state: steady.
    if [ -n "$settled" ]; then
        local band lo hi nr
        band=$(since "$W/rt-server.log" "$srv_settled" | grep -aE "^rt-server: connection $CONN: sound: playing: .*since the last: " \
            | sed -nE 's/.*since the last: ([0-9]+) to ([0-9]+) ms.*/\1 \2/p' \
            | awk 'NR == 1 { lo = $1; hi = $2 } { if ($1 < lo) lo = $1; if ($2 > hi) hi = $2 } END { if (NR) print lo, hi, NR }')
        read -r lo hi nr <<< "$band"
        [ -n "${nr:-}" ] && [ $(( hi - lo )) -le 200 ] \
            && pass "G5: the delay steady after $G5_SETTLE s ($lo to $hi ms over $nr reports)" \
            || fail "G5: the delay after $G5_SETTLE s: ${lo:-?} to ${hi:-?} ms"
    fi
    expect "G5: the output never stopped" not has_re "^audio: .*(playback stops|the output stopped)"
    if [ -n "$RECORDER" ]; then
        heard "G5: the tone steady in the last turn" "$W/g5.wav" steady --tolerance-ms 50
    else
        can_hear "G5: the tone at the end"
    fi
    end_session
    no_panic
}

# --- G4: FreeRDP's own backend ---------------------------------------------------------------
# Only with the run's own PulseAudio (pipewire-pulse): FreeRDP's pulse backend plays to
# whatever server PULSE_SERVER names, a desktop's otherwise.
case_G4() {
    if [ -z "$PRIVATE_PULSE" ]; then
        required "G4" "no sound server of the run's own (pipewire-pulse): FreeRDP's pulse backend would play to ${PULSE_SERVER:-the desktop sound server}"
        return
    fi
    start_session g4 -- --audio-backend=freerdp || return
    expect "G4: 'Loaded pulse backend for rdpsnd'" has "Loaded pulse backend for rdpsnd"
    expect "G4: not ours ('Loaded rustytsc backend for rdpsnd')" not has "Loaded rustytsc backend for rdpsnd"
    local m
    m=$(mark "$LOG")
    snd start "start$" || { stop_session; return; }
    sleep 6
    snd status "status: " && sleep 0.5
    # FreeRDP's pulse backend says no delay until PulseAudio has timing for its stream:
    # a tenth of the blocks at most.
    local line
    line=$(srv | grep -aE "^rt-server: connection $CONN: sound: status: " | tail -1)
    played "G4" "$line" 10 $(( $(figures "$line" | cut -d' ' -f2) / 10 ))
    if audio_stats "$m" | grep -q ' off$'; then
        expect "G4: the overlay says not playing (FreeRDP plays it), all along" not grep -qvE ' off$' <(audio_stats "$m")
    else
        fail "G4: no 'stats: Audio      not playing' line while it plays"
    fi
    expect "G4: our player never opens" not has_re "^audio: [0-9]+ Hz, .* buffer up to "
    if can_hear "G4: heard"; then
        record "$W/g4.wav" 3
        heard "G4: FreeRDP's backend plays the tone at smoke-sink" "$W/g4.wav" steady --tolerance-ms 50
    fi
    end_session
    no_panic
}

# --- R9: PipeWire with no sink doesn't win over PulseAudio ---------------------------------
# A second PipeWire of the run's own, bare: no session manager, so nothing links a stream
# and none has a sink. The session is pointed at it (PIPEWIRE_RUNTIME_DIR), and at the
# run's working PulseAudio (pipewire-pulse, which plays to smoke-sink).
case_R9() {
    if [ -z "$PRIVATE_PULSE" ] || ! command -v pipewire > /dev/null; then
        required "R9" "no PipeWire and pipewire-pulse of the run's own: a bare PipeWire beside a working PulseAudio can't be made"
        return
    fi
    local pulse=unix:$XDG_RUNTIME_DIR/pulse/native m

    # Finding 12's check: PULSE_SERVER set (as the Flatpak always sets it) doesn't turn
    # PipeWire off where a sink plays the stream.
    start_session r9-flatpak PULSE_SERVER="$pulse" || return
    m=$(mark "$LOG")
    snd start "start$" || { stop_session; return; }
    if wait_log "^audio: 44100 Hz, 2 channel\(s\), buffer up to 150 ms, through " 10 "$m"; then
        expect "R9: PULSE_SERVER set, a PipeWire whose sink plays it still wins ('through PipeWire')" \
            has "audio: 44100 Hz, 2 channel(s), buffer up to 150 ms, through PipeWire"
    else
        fail "R9: no player with PULSE_SERVER set ($(grep -a '^audio: ' "$LOG" | tail -3 | tr '\n' ';'))"
    fi
    end_session

    mkdir -p "$W/pw-bare"
    PIPEWIRE_RUNTIME_DIR=$W/pw-bare DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent pipewire > "$W/pw-bare.log" 2>&1 &
    BARE=$!
    local i
    for i in $(seq 25); do [ -S "$W/pw-bare/pipewire-0" ] && break; sleep 0.2; done
    [ -S "$W/pw-bare/pipewire-0" ] || { fail "R9: the bare PipeWire didn't start (see $W/pw-bare.log)"; return; }

    # PulseAudio works: it wins.
    start_session r9 PIPEWIRE_RUNTIME_DIR="$W/pw-bare" PULSE_SERVER="$pulse" || return
    m=$(mark "$LOG")
    snd start "start$" || { stop_session; return; }
    if wait_log "^audio: 44100 Hz, 2 channel\(s\), buffer up to 150 ms, through " 10 "$m"; then
        expect "R9: through PulseAudio, not the PipeWire with no sink" has "audio: 44100 Hz, 2 channel(s), buffer up to 150 ms, through PulseAudio"
        if has "audio: PipeWire has no sink for the stream; through PulseAudio"; then
            pass "R9: PipeWire took the stream, nothing played it, PulseAudio did ('PipeWire has no sink for the stream; through PulseAudio')"
        elif has_re "^audio: PipeWire: no answer within 2 s; through PulseAudio"; then
            skip "R9: the bare PipeWire never paused the stream ('no answer within 2 s'): the unlinked case isn't what was tried"
        else
            fail "R9: $(grep -a '^audio: .*PipeWire' "$LOG" | head -2 | tr '\n' ';')"
        fi
    else
        fail "R9: no player ($(grep -a '^audio: ' "$LOG" | tail -3 | tr '\n' ';'))"
    fi
    sleep 1
    record "$W/r9.wav" 3
    heard "R9: heard at smoke-sink through PulseAudio" "$W/r9.wav" steady --tolerance-ms 50

    # Finding 30: the PulseAudio server goes away mid-session (pipewire-pulse restarted):
    # the player stops, is reopened, and is heard again.
    local old
    old=$(smoke_mine "^pipewire-pulse")
    if [ -z "$old" ]; then
        fail "R9 (finding 30): the run's pipewire-pulse isn't found"
    else
        m=$(mark "$LOG")
        kill $old 2> /dev/null
        for i in $(seq 25); do kill -0 $old 2> /dev/null || break; sleep 0.2; done
        DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent pipewire-pulse > "$W/pipewire-pulse2.log" 2>&1 &
        PULSE2=$!
        for i in $(seq 50); do pactl info > /dev/null 2>&1 && break; sleep 0.2; done
        expect "R9 (finding 30): the player notices its server went ('the output stopped; reopening it')" \
            wait_log "^audio: the output stopped; reopening it$" 10 "$m"
        expect "R9 (finding 30): and plays through PulseAudio again" \
            wait_log "^audio: (44100 Hz, 2 channel\(s\), buffer up to 150 ms, through PulseAudio|PulseAudio answers; through PulseAudio)$" 12 "$m"
        sleep 1
        record "$W/r9-again.wav" 3
        heard "R9 (finding 30): heard again" "$W/r9-again.wav" steady --tolerance-ms 50
    fi
    end_session
    no_panic

    # No PulseAudio at first: the stream no sink plays is kept (nothing better), then
    # PulseAudio, once it answers. PULSE_SERVER names a socket that isn't there yet.
    rm -f "$W/pulse-later"
    start_session r9b PIPEWIRE_RUNTIME_DIR="$W/pw-bare" PULSE_SERVER="unix:$W/pulse-later" || return
    m=$(mark "$LOG")
    snd start "start$" || { stop_session; return; }
    if wait_log "^audio: 44100 Hz, 2 channel\(s\), buffer up to 150 ms, through " 10 "$m"; then
        expect "R9b: PulseAudio failing, the PipeWire stream is kept ('through PipeWire')" \
            has "audio: 44100 Hz, 2 channel(s), buffer up to 150 ms, through PipeWire"
        expect "R9b: and said why ('PipeWire has no sink for the stream yet (...); through PipeWire')" \
            has_re "^audio: PipeWire has no sink for the stream yet \(.*\); through PipeWire$"
    else
        fail "R9b: no player ($(grep -a '^audio: ' "$LOG" | tail -3 | tr '\n' ';'))"
    fi
    record "$W/r9b-unlinked.wav" 2
    heard "R9b: nothing heard meanwhile (the stream plays nowhere)" "$W/r9b-unlinked.wav" none
    m=$(mark "$LOG")
    ln -s "$XDG_RUNTIME_DIR/pulse/native" "$W/pulse-later"
    expect "R9b: PulseAudio answers: the sound moves there within 2 s or so ('PulseAudio answers; through PulseAudio')" \
        wait_log "^audio: PulseAudio answers; through PulseAudio$" 8 "$m"
    sleep 1
    record "$W/r9b.wav" 3
    heard "R9b: then heard at smoke-sink" "$W/r9b.wav" steady --tolerance-ms 50
    end_session
    no_panic
    kill "$BARE" 2> /dev/null; wait "$BARE" 2> /dev/null; BARE=
}

# --- V31: a VNC server's sound (QEMU's audio) ----------------------------------------------
# The strict RFB test server with sound (crates/rfb/examples/soundserver.rs): 20 s of 20 ms
# blocks, as QEMU's display sends a virtual machine's sound.
# start_vnc NAME FILE [ARGS...]: a session on it, signed in, its window up. Sets SPID, LOG.
start_vnc() {
    local name=$1 file=$2 i
    shift 2
    CASE=$name
    LOG=$W/$name.log
    env TMPDIR="$W" setsid timeout 120 "$BIN/rustytsc-session" "$file" --trust-file --credentials-fd=9 --stats --debug=stats,audio,vnc "$@" \
        9< <(printf 'vnc\n%s\n' "$TONE_PASSWORD") < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    if ! wait_log "signed in to the remote computer|^Connection failed|panicked" 30 || ! has "signed in to the remote computer"; then
        fail "$name: no sign-in"
        tail -5 "$LOG"
        stop_session
        return 1
    fi
    for i in $(seq 50); do [ "$(wins | wc -l)" = 1 ] && break; sleep 0.2; done
    [ "$(wins | wc -l)" = 1 ] || { fail "$name: no window"; stop_session; return 1; }
}
# tone_said N RE: the tone server's word on its Nth connection (once the client has left).
tone_said() {
    local i
    for i in $(seq 25); do grep -aqE -- "^connection $1: $2\$" "$W/tone.log" && return 0; sleep 0.2; done
    return 1
}
case_V31() {
    local secs=20 m line fill target under
    [ -x "$BIN/examples/soundserver" ] || { fail "V31: $BIN/examples/soundserver is missing: scripts/cargo.sh build -p rfb --examples --features testserver"; return; }
    printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\n' "$TONE_PORT" > "$W/tone.rustytsc"
    printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\naudiomode:i:2\n' "$TONE_PORT" > "$W/mute.rustytsc"
    # A tone only where it can only reach the run's own sink.
    "$BIN/examples/soundserver" "$TONE_PORT" "$TONE_PASSWORD" "$secs" ${PRIVATE_PW:+--tone} > "$W/tone.log" 2>&1 &
    TONE_PID=$!
    for m in $(seq 25); do grep -aq "^listening" "$W/tone.log" && break; sleep 0.2; done
    grep -aq "^listening" "$W/tone.log" || { fail "V31: the server with the tone didn't start: $(tail -1 "$W/tone.log")"; return; }

    start_vnc v31 "$W/tone.rustytsc" || return
    expect "V31: the server says it has sound and is asked for it ('vnc: the server has sound: asked for it, at 48000 Hz in stereo')" \
        wait_log "^vnc: the server has sound: asked for it, at 48000 Hz in stereo$" 5
    if player "V31: the player"; then
        if wait_log "^audio: 48000 Hz, 2 channel\(s\), buffer up to 150 ms, through " 8; then
            pass "V31: '$(player_line 48000 2 150 | head -1)'"
            if [ -n "$PRIVATE_PW" ]; then
                expect "V31: through PipeWire (the run's own: its sink plays the stream)" \
                    has "audio: 48000 Hz, 2 channel(s), buffer up to 150 ms, through PipeWire"
            fi
        else
            fail "V31: no player line ($(grep -a '^audio: ' "$LOG" | tail -3 | tr '\n' ';'))"
        fi
    fi
    # The tone heard, steady: the samples are the server's, in their order and in time.
    if can_hear "V31: the tone at the sink"; then
        sleep 1
        record "$W/v31-tone.wav" 4
        heard "V31: the server's 440 Hz tone reaches smoke-sink, steady" "$W/v31-tone.wav" steady --tolerance-ms 50
    fi
    if [ -n "$SOUND" ]; then
        # The overlay: the same Audio line an RDP session has.
        if wait_stats 1 12; then
            line=$(audio_stats | grep -vE ' (off|unread)$' | head -1)
            read -r _ fill target _ _ under _ <<< "$line"
            [ "$target" = 150 ] && [ "$under" = 0 ] \
                && pass "V31: the overlay's Audio line: 48 kHz stereo, buffer $fill of 150 ms, 0 underruns" \
                || fail "V31: the overlay's Audio line: $(sed -n "${line%% *}p" "$LOG")"
        else
            fail "V31: no Audio line in the overlay ($(audio_stats | tail -2 | tr '\n' ';'))"
        fi
    fi
    # The stream's end: what is queued plays out, and the silence after isn't an underrun.
    expect "V31: the stream's end reaches the session ('sound: the stream has ended')" wait_log " vnc: sound: the stream has ended$" $(( secs + 5 ))
    sleep 6
    if [ -n "$SOUND" ]; then
        under=$(audio_stats | awk '$2 != "off" && $2 != "unread" && $6 > m { m = $6 } END { print m + 0 }')
        [ "$under" = 0 ] && ! has_re "^audio: [0-9]+ ms: .* [1-9][0-9]* underrun\(s\)" \
            && pass "V31: $secs s played with no underrun, the stream's end included ($(audio_stats | grep -cvE ' (off|unread)$') Audio lines)" \
            || fail "V31: underruns: $under in the overlay ($(grep -aE '^audio: [0-9]+ ms: ' "$LOG" | tail -1))"
        expect "V31: every Audio line read (none in another form)" not grep -q ' unread$' <(audio_stats)
    fi
    no_panic
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
    gone 0 "closing the window"
    expect "V31: the strict server played every block and found nothing wrong in what the session sent" \
        tone_said 1 "played; it asked for the sound, 48000 Hz stereo, 16 bits signed"

    # --audio-latency reaches a VNC session's player as it does RDP's.
    if [ -n "$SOUND" ]; then
        start_vnc v31-400 "$W/tone.rustytsc" --audio-latency=400 || return
        expect "V31: --audio-latency=400: 'buffer up to 400 ms'" wait_log "^audio: 48000 Hz, 2 channel\(s\), buffer up to 400 ms, through " 8
        swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
        gone 0 "closing the window"
        expect "V31: the strict server found nothing wrong in a session that left mid-stream" \
            tone_said 2 "the client left before the tone's end; it asked for the sound, 48000 Hz stereo, 16 bits signed"
    fi

    # "Remote audio: Do not play": the server isn't told that we take sound, and no
    # player opens.
    local n=$(( $(grep -ac "^connection " "$W/tone.log") + 1 ))
    start_vnc v31-mute "$W/mute.rustytsc" || return
    sleep 2
    expect "V31 (Do not play): no sound is asked for" not has "the server has sound"
    expect "V31 (Do not play): no player opens" not has_re "^audio: [0-9]+ Hz"
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
    gone 0 "closing the window"
    expect "V31 (Do not play): the server never heard that the session takes sound" \
        tone_said "$n" "the client left before the tone's end; it never said it takes sound"
    kill "$TONE_PID" 2> /dev/null
    wait "$TONE_PID" 2> /dev/null
    TONE_PID=
    grep -a "^connection " "$W/tone.log" | grep -av ": played; \|: the client left before the tone's end; " | grep -aq . \
        && fail "V31: the strict server stopped a session: $(grep -a '^connection ' "$W/tone.log" | grep -av ': played; \|: the client left' | head -1)" \
        || pass "V31: the strict server stopped none of the sessions"
}

for c in G1 G3 G5 G4 R9 V31; do
    run "$c" || continue
    section "$c"
    "case_$c"
done

# rt-server's sound module itself: a command it doesn't know, or with nothing to act on.
# And the control for every "played" check: a session with no sound server at all (both
# named where nothing listens), whose blocks FreeRDP's client confirms all the same.
if run G1; then
    mkdir -p "$W/no-pw"
    start_session cmds PULSE_SERVER="unix:$W/no-pulse" PIPEWIRE_RUNTIME_DIR="$W/no-pw" || true
    if [ -n "${CONN:-}" ] && kill -0 "$SPID" 2> /dev/null; then
        expect "rt-server: an unknown sound command is said so" rt_command "sound loud" "^rt-server: connection $CONN: sound: unknown command \"sound loud\"$" 5
        expect "rt-server: a command with words after it is unknown" rt_command "sound start now" "^rt-server: connection $CONN: sound: unknown command \"sound start now\"$" 5
        expect "rt-server: so is a number with letters after it" rt_command "sound pause 400ms" "^rt-server: connection $CONN: sound: unknown command \"sound pause 400ms\"$" 5
        if snd start "start$"; then
            sleep 3
            snd status "status: " && sleep 0.5
            line=$(srv | grep -aE "^rt-server: connection $CONN: sound: status: " | tail -1)
            read -r _ b _ p u <<< "$(figures "$line")"
            [ "${b:-0}" -gt 3 ] && [ "${p:-0}" -ge $(( b - 3 )) ] && [ "${u:-0}" -ge $(( p - 1 )) ] \
                && pass "G1 (control): with no sound server, every block is still confirmed twice, but with no delay ($u of $p): the 'played' checks can tell" \
                || fail "G1 (control): with no sound server: ${u:-?} of ${p:-?} blocks with no delay ('${line#*sound: }')"
            snd stop "stop"
        fi
        expect "rt-server: a format the client lacks is refused" rt_command "sound format 9" "^rt-server: connection $CONN: sound: no format 9 \(the client has 4\)$" 5
        if [ -z "$PRIVATE_PW" ]; then
            expect "rt-server: no tone without --sound-tone (the desktop's sound server gets silence only)" \
                rt_command "sound tone" "^rt-server: connection $CONN: sound: no tone \(not allowed: no --sound-tone\)$" 5
            expect "rt-server: started without --sound-tone" not grep -aq "sound: channel open, .* a tone allowed" "$W/rt-server.log"
        fi
        end_session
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
