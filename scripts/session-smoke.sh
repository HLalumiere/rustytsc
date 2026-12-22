#!/usr/bin/env bash
# Smoke test for the session's own window, without a remote computer: rustytsc-session
# against FreeRDP's Sample server on this machine (tests/smoke/sample-server.sh), in a
# headless sway, driven through a virtual keyboard and pointer and checked from its log,
# the server's log, sway's window tree and pictures of the output (tests/smoke/pix.py).
# These are the live cases (tests/live/cases.toml) it stands in for:
#   B4   Ctrl+Alt+Enter leaves full screen for a window and comes back; never black;
#   A13  the full-screen connection bar shows at the top edge, and its Close ends the
#        session at once with exit 0;
#   B6   no bar when the file says so; closing the window ends the session cleanly;
#   B3   smart sizing: a 1280x720 desktop scales to the window, the remote size stays;
#   A23  --title sets the window's title exactly, --stats opens the statistics at once;
#   B7   Ctrl+Alt+Shift+F12 opens the statistics, its figures move, and closes them;
#   D4   --renderer=shm: the CPU drawing path draws the desktop and repaints;
#   C1   /l lists the outputs as sway has them, with several, a scale and a rotation;
#   and, with SMOKE_REQUIRE_GPU set (CI, which has EGL on llvmpipe), that the sessions
#   draw with EGL: "capability gpu: no" there fails, rather than every case quietly
#   running on shm.
# The server's debug log shows what reached it: the size asked for, the pointer, the
# keys. The Sample draws a 29x64 icon at the pointer (x + 10, y) on a 0xA0 grey desktop:
# that is what the pictures look for. Never type g, x, r, i, c or s into a session: the
# Sample acts on them.
#
# Usage: scripts/session-smoke.sh [--keep]
#   It runs itself inside tests/smoke/headless-env.sh (its own bus, config folders and
#   sound server: the sessions never read your consent, settings or FreeRDP store).
#   Build first: scripts/cargo.sh build -p rustytsc-session. Logs and pictures in
#   /tmp/rt-session (SMOKE_DIR).
# Interrupted, hung up, past 8 minutes or ended early by an error, it stops the sessions,
# the server and sway (--keep leaves sway, and the headless environment, running until
# Ctrl+C, only when it ends normally).
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-session}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
SAMPLE_PORT=${SAMPLE_PORT:-33891}
source "$ROOT/tests/smoke/sample-server.sh"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
# check WHAT COMMAND...: pass or fail on the command's status, with its output.
check() {
    local what=$1 out
    shift
    if out=$("$@" 2>&1); then pass "$what${out:+ ($out)}"; else fail "$what${out:+ ($out)}"; fi
}

[ -x "$BIN/rustytsc-session" ] || { echo "$BIN/rustytsc-session is missing: scripts/cargo.sh build -p rustytsc-session"; exit 2; }
for tool in grim swaymsg python3 openssl; do
    command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }
done

# Only this run's sessions (see smoke_kill), the server and sway. Once: a signal's trap
# runs it, then the exit's.
stop() {
    # Once, and whole: a signal (a second Ctrl+C, the watchdog) can't cut it short, and
    # the watchdog goes first, so it can't report a stop that a normal end is making.
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    smoke_kill TERM "^$BIN/rustytsc-session " && sleep 1
    smoke_kill KILL "^$BIN/rustytsc-session "
    smoke_stop_server
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the sessions, the server and sway"; stop; exit 130' INT TERM HUP
# Any other end too (an error under set -u, an early exit): nothing outlives the run.
trap stop EXIT

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
smoke_build_helpers || exit 2
smoke_build_server || exit 2
smoke_start_sway < /dev/null || { stop; exit 2; }
# The server's own lines (the size asked for, the pointer, the keys) are at debug level.
export WLOG_FILTER=com.freerdp.server.sample:DEBUG
smoke_start_server || { stop; exit 2; }
unset WLOG_FILTER
smoke_watchdog 480
PIX="python3 $ROOT/tests/smoke/pix.py"
GREY="160 160 160"

# The session's windows, one a line: "NAME|FULLSCREEN|X Y W H|PID" (the content's place
# on the output, whatever sway's border).
cat > "$W/wins.py" <<'PY'
import json, sys
def walk(n):
    if n.get("app_id") == sys.argv[1]:
        r, w = n["rect"], n["window_rect"]
        print("%s|%s|%d %d %d %d|%s" % (n.get("name"), n.get("fullscreen_mode", 0), r["x"] + w["x"], r["y"] + w["y"], w["width"], w["height"], n.get("pid")))
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))
PY
wins() { swaymsg -t get_tree | python3 "$W/wins.py" "$APP_ID"; }
# wait_win PREDICATE SECS: until the one session window's line matches (grep -E).
wait_win() {
    local i
    for i in $(seq $(( $2 * 5 ))); do
        [ "$(wins | wc -l)" = 1 ] && wins | grep -qE "$1" && return 0
        sleep 0.2
    done
    return 1
}
hover() { timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" "$1" "$2" 272 0; }
# keys MASK CODE: a key with modifiers held (the session reads them from the modifiers
# event; wlroots takes a new virtual keyboard's first event as its switch to it).
keys() {
    swaymsg "[app_id=\"$APP_ID\"] focus" > /dev/null
    timeout 10 "$W/vk" m0 s300 "m$1" "+$2" "-$2" m0 s300
}
picture() { grim -t ppm -o HEADLESS-1 "$W/$1.ppm"; }
# Since a mark: the lines of a log after it.
mark() { wc -l < "$1"; }
since() { tail -n +"$(( $2 + 1 ))" "$1"; }

# start_session NAME FILE ARGS...: a session on the server, signed in, its window there.
# Sets SPID and LOG. No terminal, so a question nobody expected fails it at once.
start_session() {
    local name=$1 file=$2
    shift 2
    LOG=$W/$name.log
    SERVER_MARK=$(mark "$W/server.log")
    setsid timeout 150 "$BIN/rustytsc-session" "$file" --trust-file --cert-fingerprint="$SAMPLE_FP" --credentials-fd=9 "$@" \
        9< <(printf '%s\n%s\n' "$SAMPLE_USER" "$SAMPLE_PASSWORD") < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    if ! smoke_wait "$LOG" "signed in to the remote computer|^Connection failed|panicked" 40 || ! grep -aq "signed in to the remote computer" "$LOG"; then
        fail "$name: no sign-in"
        tail -5 "$LOG"
        return 1
    fi
    wait_win . 10 || { fail "$name: no window"; return 1; }
}
# end_session [EXPECTED_STATUS]: close the window as its close button does; the session
# disconnects and ends with that status (0).
end_session() {
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
    gone "${1:-0}" "closing the window"
}
# gone STATUS HOW: the session ends within 10 s, with that status.
gone() {
    local i rc
    for i in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
    if kill -0 "$SPID" 2> /dev/null; then
        fail "$(basename "$LOG" .log): still running 10 s after $2"
        kill "$SPID" 2> /dev/null
        return 1
    fi
    wait "$SPID"; rc=$?
    [ "$rc" = "$1" ] && pass "$(basename "$LOG" .log): ended after $2 (exit $rc)" || fail "$(basename "$LOG" .log): exit $rc after $2, not $1"
}
has() { grep -aqF -- "$1" "$LOG"; }

# icon_at NAME X Y W H LX LY [DW DH]: in the picture NAME, the server's icon is where the
# pointer at window-local (LX, LY) of the window at X Y (W x H) puts it, the DWxDH desktop
# (1280x720) stretched to the window: local (lx, ly) is remote (lx*DW/W, ly*DH/H), and the
# icon is drawn from (X+10, Y), 29x64.
icon_at() {
    local name=$1 wx=$2 wy=$3 ww=$4 wh=$5 lx=$6 ly=$7
    python3 - "$wx" "$wy" "$ww" "$wh" "$lx" "$ly" "${8:-1280}" "${9:-720}" "$($PIX "$W/$name.ppm" icon "$wx" "$wy" $(( wx + ww )) $(( wy + wh )))" <<'PY'
import sys
wx, wy, ww, wh, lx, ly, dw, dh = map(int, sys.argv[1:9])
found = sys.argv[9].split()
X, Y = lx * dw // ww, ly * dh // wh
sx, sy = ww / dw, wh / dh
want = (wx + (X + 10) * sx, wy + Y * sy, wx + (X + 39) * sx, wy + (Y + 64) * sy)
if len(found) < 5:
    print(f"no icon; expected at {[round(v) for v in want]}")
    sys.exit(1)
count, *got = map(int, found)
ok = all(abs(g - w) <= 4 for g, w in zip(got, want)) and abs(count - 960 * sx * sy) <= 0.4 * 960 * sx * sy
print(f"{count} px at {got}, expected about {round(960 * sx * sy)} at {[round(v) for v in want]}")
sys.exit(0 if ok else 1)
PY
}

# What draws: the other cases run on whatever the machine gives (EGL on llvmpipe or the
# GPU, or shm), D4 forces shm.
"$BIN/rustytsc-session" --capabilities < /dev/null > "$W/capabilities.txt" 2>&1
echo "renderer: $(grep -a 'capability gpu' "$W/capabilities.txt")"
# Where EGL is known to work (SMOKE_REQUIRE_GPU), its loss fails: else every case below
# would pass on shm, and D4's renderer checks skip, with the GPU path broken.
if [ -n "${SMOKE_REQUIRE_GPU:-}" ] && ! grep -aq "capability gpu: yes" "$W/capabilities.txt"; then
    fail "no EGL where it is required (SMOKE_REQUIRE_GPU): $(grep -a 'capability gpu' "$W/capabilities.txt" || echo "no 'capability gpu' line")"
fi

# --- B4 and A13: one full-screen session with an unpinned bar -------------------------
smoke_rdp "$W/fwb.rdp" "screen mode id:i:2" "displayconnectionbar:i:1" "pinconnectionbar:i:0" "keyboardhook:i:2"
if start_session fwb "$W/fwb.rdp" --debug=window; then
    wait_win '\|1\|' 5 && pass "B4: the session starts in full screen" || fail "B4: not in full screen ($(wins))"
    has "connecting to 127.0.0.1 (1600x1000, fullscreen)" && pass "B4: it asks for the output's size" || fail "B4: no 'connecting to 127.0.0.1 (1600x1000, fullscreen)'"
    sleep 2.5
    hover 1200 800; sleep 1
    picture b4-full
    check "B4: full screen, the desktop drawn" $PIX "$W/b4-full.ppm" near 0 40 1600 1000 $GREY 10 0.95 --not 1200 790 1260 880
    check "B4: the server's icon at the pointer (the pointer reaches it)" icon_at b4-full 0 0 1600 1000 1200 800 1600 1000
    m=$(mark "$LOG")
    keys 12 28
    if wait_win '\|0\|' 5; then
        pass "B4: Ctrl+Alt+Enter leaves full screen for a window"
        sleep 0.3; picture b4-win-a
        sleep 1.2; picture b4-win-b
        check "B4: the window is never black (at once)" $PIX "$W/b4-win-a.ppm" black 0 0 1600 1000 0.005
        check "B4: the window shows the desktop" $PIX "$W/b4-win-b.ppm" near 0 0 1600 1000 $GREY 10 0.95 --not 1200 790 1260 880
        since "$LOG" "$m" | grep -aq "window: bar removed (not fullscreen)" && pass "B4: no bar in a window" || fail "B4: the bar wasn't removed"
    else
        fail "B4: still in full screen after Ctrl+Alt+Enter ($(wins))"
    fi
    m=$(mark "$LOG")
    keys 12 28
    if wait_win '\|1\|' 5; then
        pass "B4: Ctrl+Alt+Enter goes back to full screen"
        sleep 0.3; picture b4-full2
        check "B4: full screen again, never black" $PIX "$W/b4-full2.ppm" black 0 0 1600 1000 0.005
        since "$LOG" "$m" | grep -aq "window: bar created" && pass "B4: the bar comes back in full screen" || fail "B4: no bar after going back to full screen"
    else
        fail "B4: not back in full screen ($(wins))"
    fi
    since "$W/server.log" "$SERVER_MARK" | grep -aq "code:0x001C" && fail "B4: Enter reached the server" || pass "B4: the keys stayed local (no Enter at the server)"
    # One connection all along: the server was asked for a desktop once, nothing reconnected.
    n=$(since "$W/server.log" "$SERVER_MARK" | grep -ac "Client requested desktop")
    [ "$n" = 1 ] && ! has "reconnected" && pass "B4: no reconnection" || fail "B4: $n connections at the server, or a reconnection"

    # A13: the bar hides, the top edge brings it back, its Close ends the session. The
    # bar made anew in full screen hides 1.5 s on, sliding for 0.5 s.
    hover 1200 800
    for _ in $(seq 25); do since "$LOG" "$m" | grep -aq "window: bar slides up" && break; sleep 0.2; done
    sleep 0.8
    picture a13-hidden
    check "A13: the bar hides" $PIX "$W/a13-hidden.ppm" near 600 1 960 6 $GREY 10 0.9
    m=$(mark "$LOG")
    hover 300 0
    for _ in $(seq 10); do since "$LOG" "$m" | grep -aq "window: bar slides down" && break; sleep 0.2; done
    since "$LOG" "$m" | grep -aq "window: bar slides down" && pass "A13: the top edge brings the bar" || fail "A13: no bar at the top edge"
    sleep 0.3
    # On Close: the bar's last button (the bar is 580 px wide and centred), its ✕ drawn
    # light on the bar's dark at (1072, 17).
    hover 1072 17; sleep 0.2
    picture a13-hover
    check "A13: the bar is shown" $PIX "$W/a13-hover.ppm" near 600 1 960 6 33 38 48 12 0.9
    check "A13: Close (✕) is at the bar's end, under the pointer" $PIX "$W/a13-hover.ppm" near 1071 16 1074 19 235 240 245 40 0.5
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 1072 17 272 1
    gone 0 "the bar's Close"
    grep -aqE "^Connection failed|The remote session" "$LOG" && fail "A13: an error at the end" || pass "A13: no error at the end"
    [ -z "$(wins)" ] && pass "A13: the window is gone" || fail "A13: a window is left ($(wins))"
fi

# --- B6: no bar --------------------------------------------------------------------------
smoke_rdp "$W/nobar.rdp" "screen mode id:i:2" "displayconnectionbar:i:0" "keyboardhook:i:0"
if start_session nobar "$W/nobar.rdp" --debug=window; then
    wait_win '\|1\|' 5 || fail "B6: not in full screen"
    sleep 2.5
    hover 1200 800; sleep 0.5
    hover 300 0; sleep 0.8
    picture b6-top
    check "B6: nothing where the bar would be, at the top edge" $PIX "$W/b6-top.ppm" near 510 0 1090 34 $GREY 10 0.98
    grep -aq "^window: bar " "$LOG" && fail "B6: a bar was made" || pass "B6: no bar"
    keys 12 28
    wait_win '\|0\|' 5 && pass "B6: Ctrl+Alt+Enter gives a window" || fail "B6: no window after Ctrl+Alt+Enter"
    end_session 0
    grep -aqE "^Connection failed|The remote session ended \(error info" "$LOG" && fail "B6: an error at the end" || pass "B6: no error at the end"
fi

# --- B3: smart sizing --------------------------------------------------------------------
smoke_rdp "$W/smart.rdp" "screen mode id:i:1" "desktopwidth:i:1280" "desktopheight:i:720" "dynamic resolution:i:0" "smart sizing:i:1"
if start_session smart "$W/smart.rdp" --debug=window; then
    has "connecting to 127.0.0.1 (1280x720)" && pass "B3: it asks for 1280x720" || fail "B3: no 'connecting to 127.0.0.1 (1280x720)'"
    hover 800 500; sleep 1; picture b3-tiled
    check "B3: tiled 1600x1000, the icon scaled where the pointer is" icon_at b3-tiled 0 0 1600 1000 800 500
    swaymsg "[app_id=\"$APP_ID\"] floating enable, resize set 800 500, move position 100 100" > /dev/null
    if wait_win '\|100 100 800 500\|' 5; then
        sleep 0.5; hover 500 350; sleep 1; picture b3-small
        check "B3: 800x500, the desktop scaled down" icon_at b3-small 100 100 800 500 400 250
        check "B3: 800x500, the rest is the desktop" $PIX "$W/b3-small.ppm" near 100 100 900 600 $GREY 10 0.95 --not 480 320 560 420
    else
        fail "B3: the window didn't take 800x500 at 100,100 ($(wins))"
    fi
    swaymsg "[app_id=\"$APP_ID\"] resize set 1400 900, move position 100 50" > /dev/null
    if wait_win '\|100 50 1400 900\|' 5; then
        sleep 0.5; hover 800 500; sleep 1; picture b3-large
        check "B3: 1400x900, the desktop scaled up" icon_at b3-large 100 50 1400 900 700 450
    else
        fail "B3: the window didn't take 1400x900 at 100,50 ($(wins))"
    fi
    asked=$(since "$W/server.log" "$SERVER_MARK" | grep -ac "Client requested desktop")
    since "$W/server.log" "$SERVER_MARK" | grep -aq "Client requested desktop: 1280x720x" && [ "$asked" = 1 ] \
        && pass "B3: the server was asked for 1280x720 once" || fail "B3: the server was asked for $asked size(s), not 1280x720 once"
    [ "$(since "$W/server.log" "$SERVER_MARK" | grep -ac "mouse event (flags:0x0800 pos:640,360)")" -ge 3 ] \
        && pass "B3: the window's middle is the desktop's middle at every size" || fail "B3: the pointer didn't reach (640,360) at every size"
    end_session 0
fi

# --- A23: --title and --stats ------------------------------------------------------------
smoke_rdp "$W/a23.rdp" "screen mode id:i:1"
if start_session a23 "$W/a23.rdp" /w:1600 /h:1000 "--title=rustytsc live test" --stats --debug=stats; then
    wait_win '^rustytsc live test\|' 3 && pass "A23: the window's title is exactly the one given" || fail "A23: the title is '$(wins | cut -d'|' -f1)'"
    smoke_wait "$LOG" "^stats: Renderer   " 4 && pass "A23: the statistics open at once, with nothing pressed" || fail "A23: no statistics"
    sleep 1.5; picture a23
    check "A23: the statistics show" $PIX "$W/a23.ppm" near 10 20 14 150 46 46 50 14 0.95
    end_session 0
fi

# --- B7: the statistics, by their keys ---------------------------------------------------
smoke_rdp "$W/b7.rdp" "screen mode id:i:1"
if start_session b7 "$W/b7.rdp" /w:1600 /h:1000 --debug=stats; then
    wait_win '^127\.0\.0\.1 - Remote Desktop Connection\|' 3 && pass "B7: without --title, the title is the computer's" || fail "B7: the title is '$(wins | cut -d'|' -f1)'"
    sleep 1; picture b7-closed
    grep -aq "^stats: " "$LOG" && fail "B7: statistics before the keys" || pass "B7: no statistics at first"
    check "B7: nothing over the desktop at first" $PIX "$W/b7-closed.ppm" near 10 20 14 150 $GREY 10 0.95
    keys 13 88
    if smoke_wait "$LOG" "^stats: Renderer" 3; then
        pass "B7: Ctrl+Alt+Shift+F12 opens the statistics"
        # The server redraws its icon on every move: pictures come while they're open.
        for i in $(seq 0 13); do hover $(( 900 + (i % 7) * 90 )) $(( 400 + (i % 3) * 120 )); sleep 0.25; done
        for _ in $(seq 40); do [ "$(grep -ac '^stats: Updates' "$LOG")" -ge 2 ] && break; sleep 0.2; done
        picture b7-open
        check "B7: the statistics show" $PIX "$W/b7-open.ppm" near 10 20 14 150 46 46 50 14 0.95
        python3 - "$LOG" <<'PY' && pass "B7: every line filled, the figures moving" || fail "B7: the statistics' lines"
import re, sys
log = open(sys.argv[1], encoding="utf-8", errors="replace").read().splitlines()
lines = [l[len("stats: "):] for l in log if l.startswith("stats: ")]
labels = ["Renderer   ", "Codec      ", "Decode     ", "Frames     ", "Updates    ", "Bitrate    ", "Transport  ", "Network    ", "Audio      ", "Desktop    ", "Window     ", "Averaged over "]
bad = [l for l in labels if not any(x.startswith(l) and x[len(l):].strip() for x in lines)]
if bad:
    print("missing or empty:", bad); sys.exit(1)
blocks = [i for i, x in enumerate(lines) if x.startswith("Renderer")]
if len(blocks) < 2:
    print("only one block"); sys.exit(1)
second = lines[blocks[1]:]
upd = next((x for x in second if x.startswith("Updates")), "")
m = re.search(r"([0-9.]+)/s from the server", upd)
net = next((x for x in second if x.startswith("Bitrate")), "")
n = re.search(r"([0-9.]+) (kbit|Mbit)/s received on TCP", net)
checks = {
    "updates": m and float(m.group(1)) > 0,
    "TCP": n and float(n.group(1)) > 0,
    "codec": any(x == "Codec      legacy bitmaps (no graphics pipeline)" for x in lines),
    "desktop": any(x.startswith("Desktop    1600\u00d71000") for x in lines),
    "window": any(x.startswith("Window     1600\u00d71000 at scale 1.00") for x in lines),
}
failed = [k for k, v in checks.items() if not v]
print(upd.strip(), "|", net.strip(), "|", "failed: " + ", ".join(failed) if failed else "")
sys.exit(1 if failed else 0)
PY
        keys 13 88
        sleep 1.2; picture b7-hidden
        check "B7: the same keys hide them" $PIX "$W/b7-hidden.ppm" near 10 20 14 150 $GREY 10 0.95
        n1=$(grep -ac "^stats: Renderer" "$LOG"); sleep 6
        [ "$(grep -ac "^stats: Renderer" "$LOG")" = "$n1" ] && pass "B7: hidden, they stop" || fail "B7: still logging after hiding"
        since "$W/server.log" "$SERVER_MARK" | grep -aq "code:0x0058" && fail "B7: F12 reached the server" || pass "B7: F12 stayed local"
    else
        fail "B7: Ctrl+Alt+Shift+F12 opened nothing"
    fi
    end_session 0
fi

# --- D4: the CPU drawing path ------------------------------------------------------------
# Without a GPU path here, shm is what every session uses: the renderer checks then tell
# nothing apart, and are skipped (the drawing checks stand).
SHM_TELLS=
grep -aq "capability gpu: yes" "$W/capabilities.txt" && SHM_TELLS=1
if [ -n "$SHM_TELLS" ]; then
    "$BIN/rustytsc-session" --renderer=shm --capabilities < /dev/null 2>&1 | grep -aq "capability gpu: no" \
        && pass "D4: --renderer=shm: no GPU" || fail "D4: --renderer=shm still offers the GPU"
else
    echo "SKIP: D4's renderer checks (no GPU path on this machine: every session draws with shm)"
fi
smoke_rdp "$W/d4.rdp" "screen mode id:i:1"
if start_session d4 "$W/d4.rdp" /w:1600 /h:1000 --renderer=shm --stats --debug=stats,window; then
    sleep 1.5
    hover 1000 600; sleep 1; picture d4-a
    hover 300 700; sleep 1; picture d4-b
    if [ -n "$SHM_TELLS" ]; then
        has "stats: Renderer   shm (CPU copy)" && pass "D4: 'stats: Renderer   shm (CPU copy)'" || fail "D4: no 'stats: Renderer   shm (CPU copy)'"
        # (The Sample has no graphics pipeline: the Codec and Decode lines read the same
        # whatever draws, so they prove nothing here.)
        for not in "rendering with EGL/GLES" "EGL unavailable" "switching to shm buffers"; do
            has "$not" && fail "D4: '$not'" || pass "D4: no '$not'"
        done
    fi
    check "D4: the icon where the pointer is" icon_at d4-a 0 0 1600 1000 1000 600 1600 1000
    check "D4: the rest is the desktop" $PIX "$W/d4-a.ppm" near 0 0 1600 1000 $GREY 10 0.98 --not 0 0 800 270 --not 1000 590 1050 675
    check "D4: where the icon was is repainted" $PIX "$W/d4-b.ppm" near 1010 600 1039 664 $GREY 10 0.98
    check "D4: the icon at its new place" icon_at d4-b 0 0 1600 1000 300 700 1600 1000
    end_session 0
fi

smoke_stop_server

# --- C1: /l against sway's outputs (last: it adds outputs) ------------------------------
# list_check NAME: /l's lines are the ones sway's outputs make.
list_check() {
    "$BIN/rustytsc-session" /l < /dev/null > "$W/$1.out" 2> "$W/$1.err" || { fail "C1: /l failed ($1)"; return; }
    swaymsg -t get_outputs -r | python3 "$W/outputs.py" > "$W/$1.want"
    if diff "$W/$1.want" "$W/$1.out" > "$W/$1.diff"; then
        pass "C1: /l matches sway's outputs ($1: $(wc -l < "$W/$1.out") line(s))"
    else
        fail "C1: /l doesn't match sway's outputs ($1):"
        cat "$W/$1.diff"
    fi
}
cat > "$W/outputs.py" <<'PY'
import json, sys
outs = [o for o in json.load(sys.stdin) if o.get("active")]
outs.sort(key=lambda o: (o["rect"]["y"], o["rect"]["x"]))
prim = next((o for o in outs if o["rect"]["x"] == 0 and o["rect"]["y"] == 0), outs[0])
for i, o in enumerate(outs):
    m, r = o["current_mode"], o["rect"]
    pw, ph = m["width"], m["height"]
    if o.get("transform") in ("90", "270", "flipped-90", "flipped-270"):
        pw, ph = ph, pw
    extra = " primary" if o is prim else ""
    print("%d: %dx%d at %d,%d (logical %dx%d, scale %.2f)%s %s" % (i, pw, ph, r["x"], r["y"], r["width"], r["height"], pw / r["width"], extra, o["name"]))
PY
list_check one
before=$(swaymsg -t get_outputs -r | python3 -c 'import json,sys; print(" ".join(o["name"] for o in json.load(sys.stdin)))')
swaymsg create_output > /dev/null; swaymsg create_output > /dev/null
NEW=$(swaymsg -t get_outputs -r | python3 -c 'import json,sys; b=set(sys.argv[1].split()); print(" ".join(o["name"] for o in json.load(sys.stdin) if o["name"] not in b))' "$before")
set -- $NEW
if [ $# = 2 ]; then
    # sway places outputs with no position of their own: pin each.
    swaymsg "output HEADLESS-1 position 0 0" > /dev/null
    swaymsg "output $1 resolution 1280x720 position 0 1000 scale 1" > /dev/null
    swaymsg "output $2 resolution 1920x1080 position 1600 0 scale 1.5" > /dev/null
    sleep 1
    list_check three
    swaymsg "output $1 transform 90" > /dev/null; sleep 1
    list_check rotated
    for o in $NEW; do swaymsg "output $o unplug" > /dev/null 2>&1 || swaymsg "output $o disable" > /dev/null; done
else
    fail "C1: sway made no new outputs ($NEW)"
fi

if [ "$KEEP" = --keep ]; then
    # Left running on purpose: not stopped at the exit (headless-env keeps it all).
    trap - EXIT
    echo "left running: WAYLAND_DISPLAY=$WAYLAND_DISPLAY, logs and pictures in $W"
    kill "$WATCHDOG" 2> /dev/null
else
    stop
    kill "$WATCHDOG" 2> /dev/null
fi
[ $FAILED = 0 ] && echo "all passed (logs and pictures in $W)" || echo "some failed (logs and pictures in $W)"
exit $FAILED
