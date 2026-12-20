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
#        block confirmed played, with a delay; a server's pause runs it dry (an underrun
#        and a gap: the controls for the checks that say none); a change of format
#        (48 kHz) reopens it; a stop and a quick restart keep the player and should count
#        no underrun (they count one: the server's Close never reaches our backend, a SKIP
#        naming the issue to file); the server's time played matches the clock. With
#        PipeWire: the tone heard steady at the sink, silence heard as none;
#   G3   --audio-latency=400: "buffer up to 400 ms", the overlay's buffer at 400 ms first
#        and lower later, the server's delay that high at first, no underrun (and no gap
#        heard as it comes down, with PipeWire);
#   G5   long playback (60 s, SMOKE_SOAK=600 for the nightly 10 minutes) with the server's
#        clock 0.3 % fast, then 0.3 % slow: no underrun, no overflow, the client's drift
#        correction following the server's clock (the two halves' averages apart), every
#        block played, the delay steady (and the tone steady at the end, with PipeWire);
#   G4   --audio-backend=freerdp: "Loaded pulse backend for rdpsnd", never ours; it plays
#        (the tone heard, every block confirmed); the overlay says not playing. Only with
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
#   (CI). Interrupted (INT, TERM, a hangup), past 6 minutes (plus the soak), or ended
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
SOAK=${SMOKE_SOAK:-60}
source "$ROOT/tests/smoke/headless-sway.sh"
RT_PORT=${RT_PORT:-33894}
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

# Only this run's sessions and recorders (see smoke_kill), the servers it started, sway.
# Once: the signal traps run it, then the exit trap again.
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_kill TERM "^$BIN/rustytsc-session " && sleep 1
    smoke_kill KILL "^$BIN/rustytsc-session "
    smoke_kill TERM "^(timeout -s INT [0-9]+ )?(pw-record|parec) "
    [ -n "${BARE:-}" ] && kill "$BARE" 2> /dev/null
    [ -n "${PULSE2:-}" ] && kill "$PULSE2" 2> /dev/null
    rt_stop_server
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the sessions, the server and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"; mkdir -p "$W"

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
    pass "tone.py: a steady tone, a 300 ms hole, silence, noise and clicks are told apart"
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
# wait_srv RE SECS: the server's log has one since the session's start.
wait_srv() {
    local i
    for i in $(seq $(( $2 * 5 ))); do srv_grep "$1" && return 0; sleep 0.2; done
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
# drift_mean FROM TO: the drift's average over the Audio lines between those lines of the
# log, and how many: "PERCENT N" (nothing without one).
drift_mean() {
    audio_stats "$1" | awk -v to="$2" '$1 <= to && $2 != "off" && $2 != "unread" { s += $5; n++ }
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
# "PLAYED_MS BLOCKS CONFIRMS PLAYED_BLOCKS".
figures() { sed -nE 's/.*played ([0-9]+) ms(,| in) ([0-9]+) blocks, ([0-9]+) confirms, ([0-9]+) blocks played.*/\1 \3 \4 \5/p' <<< "$1"; }
# all_played WHAT LINE: every block sent was confirmed played (but the last few, on their
# way), each confirmed twice.
all_played() {
    local f ms b c p
    f=$(figures "$2")
    read -r ms b c p <<< "$f"
    if [ -n "$f" ] && [ "$b" -gt 0 ] && [ "$p" -ge $(( b - 3 )) ] && [ "$c" -ge $(( 2 * p )) ]; then
        pass "$1: every block confirmed played ($b sent, $p played, $c confirms)"
    else
        [ -n "$f" ] || f="no figures in: $2"
        fail "$1: not every block confirmed played ($f)"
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
# gap), its first 300 ms skipped (the recorder linking).
heard() {
    local what=$1 file=$2 want=$3 out rc
    shift 3
    out=$(python3 "$ROOT/tests/smoke/tone.py" "$file" --want "$want" --skip-ms 300 "$@" 2>&1); rc=$?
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
# The tone (with PipeWire) or silence: what the server plays.
SOUND_KIND=silence
[ -n "$PRIVATE_PW" ] && SOUND_KIND="a 440 Hz tone"
# The player line: "audio: RATE Hz, CH channel(s), buffer up to MS ms, through OUTPUT".
player_line() { grep -aE "^audio: $1 Hz, $2 channel\(s\), buffer up to $3 ms, through " "$LOG"; }

# --- G1: playback ------------------------------------------------------------------------
case_G1() {
    start_session g1 || return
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
    all_played "G1" "$(srv | grep -aE "^rt-server: connection $CONN: sound: status: " | tail -1)"
    if [ -n "$SOUND" ]; then
        line=$(srv | grep -aE "^rt-server: connection $CONN: sound: status: " | tail -1)
        local d=${line##*delay }; d=${d%% ms*}
        [[ "$d" =~ ^[0-9]+$ ]] && [ "$d" -gt 0 ] && [ "$d" -lt 2000 ] \
            && pass "G1: the client says when each block is heard (delay $d ms)" || fail "G1: no delay from the client ('$line')"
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
    m=$(mark "$LOG")
    snd "format 1" "format 1$"
    expect "G1: the server stops the stream for the new format" \
        wait_srv "^rt-server: connection $CONN: sound: stopped for another format: played [0-9]+ ms " 5
    expect "G1: and plays 48 kHz stereo" wait_srv "^rt-server: connection $CONN: sound: playing format 1 \(WAVE_FORMAT_PCM 48000 Hz 2 ch 16 bit\)" 5
    t0=$(now_ms)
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
    # Stop, and start again at once: the player stays (the same format), and its running
    # dry after the server's Close is the sound's end, not an underrun (the pause above is
    # the control: the same silence without a Close counts one). Within a second of the
    # buffer running dry, or no underrun would be counted either way.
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
        all_played "G1 (48 kHz)" "$line"
    else
        fail "G1: no stream summary at the stop"
    fi
    sleep 0.3
    snd start "start$"
    expect "G1: playing again after the stop" wait_srv "^rt-server: connection $CONN: sound: playing format 1 .*$" 5
    sleep 7
    if [ -n "$SOUND" ]; then
        local players
        players=$(player_line 48000 2 150 | wc -l)
        [ "$players" = 1 ] && pass "G1: the player is kept across the stop (one 48 kHz player line)" \
            || fail "G1: $players player lines for 48 kHz: reopened across a stop of the same format"
        # The 48 kHz player's count (0 before the stop), in the overlay and its own lines.
        local over_n own_n
        line=$(audio_stats "$m" | grep -vE ' (off|unread)$' | tail -1)
        read -r _ _ _ _ _ over_n _ <<< "$line"
        own_n=$(since "$LOG" "$m" | sed -nE 's/^audio: [0-9]+ ms: .* ([0-9]+) underrun\(s\).*/\1/p' | sort -n | tail -1)
        if [ "${over_n:-x}" = 0 ] && [ "${own_n:-0}" = 0 ]; then
            pass "G1: no underrun from the stop and the quick restart (overlay: 0)"
        elif [ "${over_n:-x}" = 1 ] && [ "${own_n:-0}" -le 1 ]; then
            # FreeRDP's client doesn't pass the server's Close on to the device (its
            # rdpsnd_recv_close_pdu only logs): our backend never hears the stream ended.
            skip "G1: the stop and the quick restart counted as one underrun (issue to file: The server's Close never reaches our audio backend: a sound's end counts as an underrun)"
        else
            fail "G1: the stop and the restart: ${over_n:-no} underrun(s) in the overlay, ${own_n:-0} in the player's lines ($(sed -n "${line%% *}p" "$LOG" 2> /dev/null))"
        fi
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
    if wait_srv "^rt-server: connection $CONN: sound: playing: played " 8; then
        line=$(srv | grep -aE "^rt-server: connection $CONN: sound: playing: played " | head -1)
        local most=${line##* to }; most=${most%% ms*}
        [[ "$most" =~ ^[0-9]+$ ]] && [ "$most" -ge 350 ] \
            && pass "G3: the server's delay reaches the buffer's 400 ms (${most} ms in the first 5 s)" \
            || fail "G3: the server's delay in the first 5 s: '$line'"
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
# The server's clock 0.3 % fast for the first half, then 0.3 % slow: the client's drift
# correction follows it (each half's average, its first 10 s left out), with no underrun
# or overflow, every block played, the delay steady. (The drift is clamped at ±0.5 %: a
# check that it stays within would never fail.)
case_G5() {
    player "G5" || return
    start_session g5 || return
    local m half=$(( SOAK / 2 )) t0 t1 h1 h2
    m=$(mark "$LOG")
    snd "skew 3000" "skew 3000 ppm$"
    snd start "start$" || { stop_session; return; }
    t0=$(now_ms)
    echo "G5: playing for $SOAK s, the server 0.3 % fast, then 0.3 % slow"
    sleep 10
    h1=$(mark "$LOG")
    sleep $(( half - 10 ))
    local hs srv_half
    hs=$(mark "$LOG")
    snd "skew -3000" "skew -3000 ppm$"
    srv_half=$(mark "$W/rt-server.log")
    sleep 10
    h2=$(mark "$LOG")
    if [ -n "$RECORDER" ]; then
        sleep $(( SOAK - half - 30 > 0 ? SOAK - half - 30 : 0 ))
        record "$W/g5.wav" 20
    else
        sleep $(( SOAK - half - 10 ))
    fi
    local he
    he=$(mark "$LOG")
    snd stop "stop$"
    t1=$(now_ms)
    wait_srv "^rt-server: connection $CONN: sound: stopped: played " 5
    local stats under over n
    stats=$(audio_stats "$m" | grep -vE ' (off|unread)$')
    n=$(grep -c . <<< "$stats")
    under=$(awk '$6 != 0' <<< "$stats" | wc -l)
    over=$(awk '$7 != 0' <<< "$stats" | wc -l)
    [ "$n" -ge $(( SOAK / 5 - 2 )) ] && [ "$under" = 0 ] \
        && pass "G5: no underrun in $SOAK s ($n Audio lines; G1's pause shows one is counted)" \
        || fail "G5: $under of $n Audio lines with underruns (or too few lines: $n)"
    [ "$over" = 0 ] && pass "G5: no overflow" || fail "G5: overflows ($over lines)"
    # The drift's average over each half, its first 10 s left out (settling).
    local d1 n1 d2 n2
    read -r d1 n1 <<< "$(drift_mean "$h1" "$hs")"
    read -r d2 n2 <<< "$(drift_mean "$h2" "$he")"
    # Their difference, not each sign: the sink's own clock adds its offset to both (WSLg's
    # read up to +0.36 % with the server's at 0). The server's swing is 0.6 %, the drift
    # clamped at ±0.5 %: at least 0.25 between them. Both at 0 (no skew), it read -0.32.
    if [ -n "${d1:-}" ] && [ -n "${d2:-}" ] && awk -v a="$d1" -v b="$d2" 'BEGIN { exit !(a - b >= 0.25) }'; then
        pass "G5: the client's drift follows the server's clock (${d1} % on average while 0.3 % fast, ${d2} % while 0.3 % slow; $n1 and $n2 lines)"
    else
        fail "G5: the drift doesn't follow the server's clock (${d1:-?} % while 0.3 % fast, ${d2:-?} % while 0.3 % slow: less than 0.25 apart; ${n1:-0} and ${n2:-0} lines)"
    fi
    local line ms wall=$(( t1 - t0 ))
    line=$(srv | grep -aE "^rt-server: connection $CONN: sound: stopped: played " | tail -1)
    all_played "G5" "$line"
    ms=$(figures "$line"); ms=${ms%% *}
    [ -n "$ms" ] && [ $(( ms > wall ? ms - wall : wall - ms )) -le $(( wall / 100 + 500 )) ] \
        && pass "G5: $ms ms played in $wall ms (+0.3 % then -0.3 %)" || fail "G5: ${ms:-?} ms played in $wall ms"
    # The delay the client reports, in the second half's reports: steady.
    local band
    band=$(since "$W/rt-server.log" "$srv_half" | grep -aE "^rt-server: connection $CONN: sound: playing: .*since the last: " \
        | sed -nE 's/.*since the last: ([0-9]+) to ([0-9]+) ms.*/\1 \2/p' \
        | awk 'NR == 1 { lo = $1; hi = $2 } { if ($1 < lo) lo = $1; if ($2 > hi) hi = $2 } END { if (NR) print lo, hi, NR }')
    read -r lo hi nr <<< "$band"
    [ -n "${nr:-}" ] && [ $(( hi - lo )) -le 200 ] \
        && pass "G5: the delay steady in the second half ($lo to $hi ms over $nr reports)" \
        || fail "G5: the delay in the second half: ${lo:-?} to ${hi:-?} ms"
    expect "G5: the output never stopped" not has_re "^audio: .*(playback stops|the output stopped)"
    if [ -n "$RECORDER" ]; then
        heard "G5: the tone steady in the last 20 s" "$W/g5.wav" steady --tolerance-ms 50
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
    all_played "G4" "$(srv | grep -aE "^rt-server: connection $CONN: sound: status: " | tail -1)"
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

for c in G1 G3 G5 G4 R9; do
    run "$c" || continue
    section "$c"
    "case_$c"
done

# rt-server's sound module itself: a command it doesn't know, or with nothing to act on.
if run G1; then
    start_session cmds || true
    if [ -n "${CONN:-}" ] && kill -0 "$SPID" 2> /dev/null; then
        expect "rt-server: an unknown sound command is said so" rt_command "sound loud" "^rt-server: connection $CONN: sound: unknown command \"sound loud\"$" 5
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
