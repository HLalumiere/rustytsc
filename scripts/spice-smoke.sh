#!/usr/bin/env bash
# Smoke test for SPICE sessions: rustytsc-session on a real QEMU's SPICE display, in a
# headless sway, driven through a virtual keyboard and pointer. No remote computer, and no
# system in the machine: it boots from one sector (tests/smoke/ses-boot.S), which writes
# every byte of its keyboard and PS/2 mouse on the serial line and changes its screen's
# size on two keys.
#
# What it checks (docs/PROTOCOLS-PLAN.md, S1 and S2), a case each:
#   console   a connection named by its address (spice://) shows the machine's screen in a
#             window of its size, and says it isn't encrypted; keys arrive as the keys they
#             are, those of the extended set and Pause too; the machine's screen going from
#             720x400 to 1024x768 and back, the desktop follows, edge to edge; without a
#             tablet the machine's mouse goes as far as ours does, and with the pointer
#             locked past the window's edge; the window closed ends the session (exit 0);
#   shm       the same screen and its new size without the GPU (--renderer=shm);
#   tablet    a machine that takes a place: the log doesn't say otherwise, and QEMU's
#             trace has the click where the window was clicked, and the wheel;
#   ticket    a password: a wrong one is asked for again and the right one gets in; three
#             wrong ones end it, and why; no answer ends it; none of them is in the log;
#   tls       a port with TLS and a certificate nobody vouches for: it is asked about, and
#             with "always" not again; nothing says that the session isn't encrypted, and
#             keys arrive; a typed password is remembered, and
#             the next session signs in with nobody asked; another certificate on the same
#             port is said to have changed, and so is a port that no longer has TLS;
#   trust     a certificate that verifies is asked about by nobody; one that
#             --cert-fingerprint names, or doesn't; "Require it" and a port without TLS; a
#             server that keeps a channel out of TLS gets none of it; a saved password
#             isn't sent without TLS unless the user goes on;
#   agent     the agent of a real system (spice-vdagentd and spice-vdagent, run here with
#             an X server of their own, the machine only passing their bytes on:
#             tests/smoke/ses-agent.S): its desktop takes the window's new size;
#             text and a picture copied on either side are pasted on the other, each
#             side's line ends its own; with "Clipboard" off nothing goes either way;
#   ends      nobody listening, and a machine that goes away: each says so.
#
# Usage: scripts/spice-smoke.sh [CASE...]   (all; they don't meet, and run at once)
#   Build first: scripts/cargo.sh build -p rustytsc-session.
#   Logs in /tmp/rt-spice-smoke/CASE (SMOKE_DIR). Needs QEMU with its SPICE module
#   (Ubuntu: qemu-system-x86, qemu-system-modules-spice), spice-client-glib, gcc and openssl; the
#   case agent also spice-vdagent, Xvnc, xrandr, wl-clipboard and Python with GTK 4.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BASE=${SMOKE_DIR:-/tmp/rt-spice-smoke}
ALL="console shm tablet ticket tls trust agent ends"
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    for tool in qemu-system-x86_64 gcc ld swaymsg python3 grim openssl; do command -v "$tool" > /dev/null || { echo "spice-smoke: $tool is missing"; exit 2; }; done
    [[ "$(qemu-system-x86_64 -machine none -spice help 2>&1)" == *port=* ]] || { echo "spice-smoke: this QEMU has no SPICE"; exit 2; }
    [ $# = 0 ] && set -- $ALL
    rm -rf "$BASE"
    mkdir -m 700 "$BASE" || { echo "can't make $BASE afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
    pids=()
    trap 'kill "${pids[@]}" 2> /dev/null; wait; exit 130' INT TERM HUP
    for c in "$@"; do
        [[ " $ALL " == *" $c "* ]] || { echo "spice-smoke: no case $c ($ALL)"; exit 2; }
        bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$c" > "$BASE/$c.out" 2>&1 &
        pids+=($!)
    done
    rc=0
    for i in "${!pids[@]}"; do
        wait "${pids[$i]}" || rc=1
        c=${*:$(( i + 1 )):1}
        grep -aE "^(PASS|FAIL|SKIP):" "$BASE/$c.out" | sed "s/: /: $c: /"
        grep -aq "^spice-smoke: done" "$BASE/$c.out" || { echo "FAIL: $c: it didn't run to its end"; tail -5 "$BASE/$c.out"; rc=1; }
    done
    [ "$rc" = 0 ] && echo "spice-smoke: all passed" || echo "spice-smoke: FAILED"
    exit "$rc"
fi

CASE=$1
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=$BASE/$CASE
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
# A port for each case.
# (Away from the VNC scripts', whose X servers have those from 5900 on; 100, 200 and 300
# above are for a case's further ones.)
PORT=34000
for c in $ALL; do PORT=$(( PORT + 1 )); [ "$c" = "$CASE" ] && break; done
source "$ROOT/tests/smoke/headless-sway.sh"
source "$ROOT/tests/smoke/input.sh"
pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
[ -x "$BIN/rustytsc-session" ] || { echo "FAIL: the session is missing: scripts/cargo.sh build -p rustytsc-session"; exit 2; }
mkdir -m 700 "$W" || exit 2

stop_machine() { [ -n "${QEMU_PID:-}" ] && kill "$QEMU_PID" 2> /dev/null && wait "$QEMU_PID" 2> /dev/null; QEMU_PID=; }
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    kb_stop
    drop_pointer
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "^$BIN/rustytsc-session "
    [ -n "${RELAY_PID:-}" ] && kill "$RELAY_PID" 2> /dev/null
    for pid in ${GUEST_PIDS:-}; do kill "$pid" 2> /dev/null; done
    stop_machine
    smoke_stop_sway
}
trap 'stop; exit 130' INT TERM HUP
trap stop EXIT
smoke_build_helpers && smoke_start_sway < /dev/null || { stop; exit 2; }
smoke_watchdog 100
kb_start || { echo "vk didn't start"; stop; exit 2; }
keep_pointer
swaymsg "for_window [app_id=\"$APP_ID\"] floating enable" > /dev/null
cat > "$W/wins.py" <<'PY'
import json, sys
def walk(n):
    if n.get("app_id") == sys.argv[1]:
        r, w = n["rect"], n["window_rect"]
        print("%d %d %d %d" % (r["x"] + w["x"], r["y"] + w["y"], w["width"], w["height"]))
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))
PY
box() { read -r WX WY WW WH <<< "$(swaymsg -t get_tree | python3 "$W/wins.py" "$APP_ID" | head -1)"; }
# sector NAME: the guest of one sector tests/smoke/NAME.S, as the disk NAME.img.
sector() { gcc -c -m32 "$ROOT/tests/smoke/$1.S" -o "$W/$1.o" && ld -m elf_i386 -Ttext 0x7c00 --oformat binary "$W/$1.o" -o "$W/$1.img" || { fail "the guest didn't build"; return 1; }; }
# at X Y: the output's pixel for the desktop's (DW DH its size).
DW=720 DH=400
at() { echo "$(( WX + $1 * WW / DW )) $(( WY + $2 * WH / DH ))"; }
mark() { wc -l < "$1" 2> /dev/null || echo 0; }
since() { tail -n +"$(( $2 + 1 ))" "$1" | tr -d '\r'; }
# until_line FILE ERE SECS [MARK]
until_line() {
    local i
    for i in $(seq $(( $3 * 10 ))); do since "$1" "${4:-0}" 2> /dev/null | grep -aqE -- "$2" && return 0; sleep 0.1; done
    return 1
}
# log_says WHAT ERE SECS [MARK]
log_says() { if until_line "$LOG" "$2" "$3" "${4:-0}"; then pass "$1"; else fail "$1: no line like '$2'"; tail -4 "$LOG"; fi; }

# bare ARGS...: a machine with nothing to boot, its firmware's text on its SPICE display at
# $PORT. machine ARGS...: the one-sector guest's. Set SERIAL and TRACE.
bare() {
    TRACE=$W/trace
    timeout 90 qemu-system-x86_64 -nodefaults -m 32 -vga std -display none -monitor none "$@" > "$TRACE" 2>&1 &
    QEMU_PID=$!
}
machine() {
    SERIAL=$W/serial
    sector ses-boot || return 1
    bare -machine pc,accel=kvm:tcg -drive "format=raw,file=$W/ses-boot.img,if=floppy" -serial "file:$SERIAL" "$@"
    until_line "$SERIAL" "^ready" 20 || { fail "the guest didn't come up"; tail -3 "$TRACE"; return 1; }
}
OPEN="addr=127.0.0.1,port=$PORT,disable-ticketing=on"
printf 'full address:s:spice://127.0.0.1:%s\nscreen mode id:i:1\n' "$PORT" > "$W/vm.rustytsc"
# session ARGS...: a session with nobody to ask, and its window.
session() {
    LOG=$W/session.log
    setsid timeout 80 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file --debug=spice "$@" < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    window
}
window() {
    local i
    until_line "$LOG" "signed in to the remote computer" 20 || { fail "no picture"; tail -5 "$LOG"; return 1; }
    for i in $(seq 50); do box; [ -n "${WH:-}" ] && break; sleep 0.1; done
    [ -n "${WH:-}" ] || { fail "no window"; return 1; }
    sleep 1
    box
}
# gone STATUS HOW
gone() {
    local i rc
    for i in $(seq 100); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.1; done
    kill -0 "$SPID" 2> /dev/null && { fail "still running 10 s after $2"; kill "$SPID"; return 1; }
    wait "$SPID"; rc=$?
    [ "$rc" = "$1" ] && pass "ended after $2 (exit $rc)" || fail "exit $rc after $2, not $1"
    grep -aqE "panicked|CRITICAL" "$LOG" && fail "in the log: $(grep -a -m1 -E 'panicked|CRITICAL' "$LOG")"
}
close_window() { swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1; gone 0 "closing the window"; }

# What the guest had since the mark G: bytes KIND (k, m).
bytes() { since "$SERIAL" "$G" | awk -v k="$1" '$1 == k { printf "%s%s", s, $2; s = " " }'; }
until_bytes() {
    local i got=
    for i in $(seq 30); do got=$(bytes "$1"); [ "$got" = "$2" ] && break; sleep 0.1; done
    [ "$got" = "$2" ] && pass "$3 ($got)" || fail "$3: the machine got '$got', not '$2'"
}
# moved: how far its mouse went (reports of three bytes, up counted as more).
moved() {
    python3 -c '
import sys
b = [int(x, 16) for x in sys.argv[1].split()]
x = y = 0
for f, dx, dy in zip(b[::3], b[1::3], b[2::3]):
    x += dx - (256 if f & 0x10 else 0)
    y -= dy - (256 if f & 0x20 else 0)
print(x, y)' "$(bytes m)"
}
rows_at() { python3 "$ROOT/tests/smoke/pix.py" "$W/large.ppm" find 0 0 "$SWAY_W" "$SWAY_H" $1 60; }
# sizes: the guest's keys "1" (1024x768, green rows at the top and red at the bottom) and "2".
sizes() {
    local i top bottom before
    kb +2 -2
    log_says "the machine's screen becomes 1024x768, and the desktop with it" "spice: the desktop is now 1024x768" 5
    for i in $(seq 20); do
        sleep 0.2
        # (All of it on the output, 1600x1000: a window keeps its corner as it grows.)
        swaymsg "[app_id=\"$APP_ID\"] move position 100 100" > /dev/null
        grim -t ppm "$W/large.ppm"
        box
        top=$(rows_at "0 255 0") bottom=$(rows_at "255 0 0")
        [[ "$top" == "$WX $WY $(( WX + WW - 1 )) "* && "$bottom" == "$WX "*" $(( WX + WW - 1 )) $(( WY + WH - 1 ))" ]] && break
    done
    [[ "$top" == "$WX $WY $(( WX + WW - 1 )) "* && "$bottom" == "$WX "*" $(( WX + WW - 1 )) $(( WY + WH - 1 ))" ]] \
        && pass "all of it shows, edge to edge of the ${WW}x$WH window" || fail "1024x768 in the window at $WX,$WY ${WW}x$WH: top rows at '$top', bottom ones at '$bottom'"
    before=$(mark "$LOG")
    kb +3 -3
    log_says "and 720x400 again" "spice: the desktop is now 720x400" 5 "$before"
}

case_console() {
    local before i
    machine -spice "$OPEN" && session || return
    [ "$WW $WH" = "720 400" ] && pass "the machine's text screen, 720x400, in a window of its size" || fail "a window of ${WW}x$WH"
    grim -t ppm "$W/text.ppm"
    python3 "$ROOT/tests/smoke/pix.py" "$W/text.ppm" far $(at 0 0) $(at 719 399) 0 0 0 100 100 && pass "with the firmware's text on it" || fail "the screen is black"
    swaymsg -t get_tree | grep -q '"name": "Not encrypted - ' && pass "the title says that it isn't encrypted" || fail "the title doesn't say that it isn't encrypted"
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(at 360 200) 272 0
    sleep 0.5
    G=$(mark "$SERIAL")
    kb +30 -30 +42 +31 -31 -42 +97 -97 +103 -103 +86 -86
    until_bytes k "1e 9e 2a 1f 9f aa e0 1d e0 9d e0 48 e0 c8 56 d6" "each key arrives as the key it is"
    G=$(mark "$SERIAL")
    kb +119 -119
    until_bytes k "e1 1d 45 e1 9d c5" "Pause too"
    sizes
    log_says "the log says that the mouse takes how far the pointer moved" "mouse takes how far the pointer moved, not where it is: Ctrl\+Alt\+M" 1
    box
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(at 360 200) 272 0
    sleep 0.5
    G=$(mark "$SERIAL")
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" "@$(at 360 200 | tr ' ' ,)" "~$(at 460 140 | tr ' ' ,),10,20" s200
    sleep 0.5
    [ "$(moved)" = "100 -60" ] && pass "its mouse moves as ours does (100 across, 60 up)" || fail "ours went 100 across and 60 up, the machine's $(moved)"
    before=$(mark "$LOG")
    kb +29 +56 m12 +50 -50 m0 -56 -29
    log_says "Ctrl+Alt+M locks the pointer" "^relative mouse: locked, its motion goes as deltas" 5 "$before"
    G=$(mark "$SERIAL")
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(for i in $(seq 30); do echo ">40,-20 s15"; done) c272 s200
    sleep 0.5
    [ "$(moved)" = "1200 -600" ] && pass "locked, it goes as far as ours, past the window's edge" || fail "locked, ours went 1200 across and 600 up, the machine's $(moved)"
    bytes m | tr ' ' '\n' | awk 'NR % 3 == 1 && $1 ~ /[9b]$/ { n++ } END { exit !n }' && pass "and a click arrives" || fail "no button in the machine's reports"
    kb +29 +56 m12 +50 -50 m0 -56 -29
    close_window
}
case_shm() {
    machine -spice "$OPEN" && session --renderer=shm || return
    sizes
    close_window
}
case_tablet() {
    local before before2
    # (No PS/2 controller: QEMU takes its mouse before a tablet no driver has asked for.)
    bare -machine pc,accel=kvm:tcg,i8042=off -device qemu-xhci -device usb-tablet -trace input_event_abs -trace input_event_btn -spice "$OPEN"
    sleep 2
    session || return
    before=$(mark "$TRACE")
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(at 180 300) 272 1
    # QEMU's places: 0 to 0x7fff over the screen's pixels.
    until_line "$TRACE" "^input_event_btn .*left.*down 0" 5 "$before"
    [ "$(since "$TRACE" "$before" | grep -a -c "^input_event_btn .*left")" = 2 ] && pass "a click arrives, its press and its release" || { fail "no click in QEMU's trace"; since "$TRACE" "$before" | grep -a btn; }
    before2=$(mark "$TRACE")
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" "@$(at 180 300 | tr ' ' ,)" v1 s200
    until_line "$TRACE" "^input_event_btn .*wheel-down.*down 0" 5 "$before2" && pass "a notch of the wheel too" || { fail "no wheel in QEMU's trace"; since "$TRACE" "$before2" | grep -a btn; }
    since "$TRACE" "$before" | grep -a abs | python3 -c '
import re, sys
v = {}
for line in sys.stdin:
    m = re.search(r"axis (\w+).*value (0x[0-9a-f]+|\d+)", line)
    if m: v[m[1]] = int(m[2], 0)
x, y = v.get("x", -1) * 720 / 0x7fff, v.get("y", -1) * 400 / 0x7fff
print("%.1f %.1f" % (x, y))
sys.exit(not (abs(x - 180) <= 2 and abs(y - 300) <= 2))' > "$W/place" \
        && pass "where the window was clicked ($(cat "$W/place"))" || { fail "clicked at 180 300, the machine has $(cat "$W/place")"; since "$TRACE" "$before" | tail -5; }
    grep -aq "how far the pointer moved" "$LOG" && fail "the log says that the mouse takes motion"
    close_window
}
# on_terminal NAME [--answer PROMPT REPLY]...
on_terminal() {
    LOG=$W/$1.log
    shift
    python3 "$ROOT/tests/smoke/pty-run.py" "$LOG" 40 "$@" -- "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file --debug=spice &
    SPID=$!
}
case_ticket() {
    # (A password of this test's own.)
    machine -object secret,id=ticket,data=smoke-right -spice "addr=127.0.0.1,port=$PORT,password-secret=ticket" || return
    on_terminal right --answer "Password:" smoke-wrong --answer "Remember" n --answer "Password:" smoke-right --answer "Remember" n
    window && pass "a wrong password is asked for again, and the right one gets in" || return
    log_says "the wrong one is said" "^spice: the server didn't accept the password; asking again" 1
    log_says "the question says that the connection isn't encrypted" "tty: .*not encrypted" 1
    close_window
    on_terminal wrong --answer "Password:" smoke-w1 --answer "Remember" n --answer "Password:" smoke-w2 --answer "Remember" n --answer "Password:" smoke-w3 --answer "Remember" n
    gone 1 "three wrong passwords"
    log_says "and says why" "^Connection failed.*didn't accept the password|didn't accept the password$" 1
    LOG=$W/nobody.log
    setsid timeout 30 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file --debug=spice < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    for _ in $(seq 100); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.1; done
    kill -0 "$SPID" 2> /dev/null && fail "nobody to ask: still running" || pass "nobody to ask: it ends"
    grep -aqE "smoke-(right)" <(grep -av "^tty: " "$W"/*.log) && fail "the password is in a log" || pass "the password is in no log of ours"
}
# identity NAME: a self-signed certificate for this machine, as QEMU wants it (NAME/).
identity() {
    mkdir "$W/$1"
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=smoke.test" -addext "subjectAltName=DNS:smoke.test,IP:127.0.0.1" \
        -keyout "$W/$1/server-key.pem" -out "$W/$1/server-cert.pem" 2> /dev/null || { fail "openssl made no certificate"; return 1; }
    cp "$W/$1/server-cert.pem" "$W/$1/ca-cert.pem"
}
fingerprint() { openssl x509 -in "$W/$1/server-cert.pem" -noout -fingerprint -sha256 | sed 's/^.*=//' | tr 'A-F' 'a-f'; }
# with_tls NAME ARGS: a machine whose port has TLS, showing NAME's certificate.
with_tls() { machine "${@:3}" -spice "addr=127.0.0.1,tls-port=$PORT,x509-dir=$W/$1,$2"; }
SERVERS=$XDG_CONFIG_HOME/rustytsc/servers
case_tls() {
    identity one && identity two || return
    local ticket="password-secret=ticket" secret="-object secret,id=ticket,data=smoke-right"
    with_tls one "$ticket" $secret || return
    on_terminal first --answer "Connect anyway" a --answer "Password:" smoke-right --answer "Remember this password" y
    window && pass "a certificate nobody vouches for is asked about, and the password after it" || return
    log_says "with its fingerprint" "tty: .*sha256: +$(fingerprint one)" 1
    grep -aq "not encrypted" "$LOG" && fail "it is said not to be encrypted" || pass "nothing says that it isn't encrypted"
    swaymsg -t get_tree | grep -q '"name": "Not encrypted - ' && fail "but the title does" || pass "nor does the title"
    grep -qx "spice	127.0.0.1:$PORT	certificate	$(fingerprint one | tr -d :)" "$SERVERS" && pass "\"always\" is kept" || { fail "not kept"; cat "$SERVERS"; }
    log_says "the password is saved" "keyring: saved the password for the SPICE server 127.0.0.1:$PORT" 5
    G=$(mark "$SERIAL")
    kb +30 -30
    until_bytes k "1e 9e" "a key arrives, inside TLS"
    close_window
    session && pass "the next session asks nobody: the certificate is known, the password saved" || return
    log_says "and says whose password it uses" "keyring: signing in to the SPICE server 127.0.0.1:$PORT with the saved password" 1
    close_window
    stop_machine
    with_tls two "$ticket" $secret || return
    on_terminal changed --answer "Connect anyway" n
    gone 1 "no to another certificate on the same port"
    log_says "which was said to have changed" "tty: .*certificate CHANGED" 1
    grep -aq "with the saved password" "$LOG" && fail "the saved password was used" || pass "and got no password"
    stop_machine
    # The same port without TLS: someone may stand in for the server.
    machine $secret -spice "addr=127.0.0.1,port=$PORT,$ticket" || return
    on_terminal less --answer "Connect anyway" n
    gone 1 "no to the same port without TLS"
    log_says "which was said to have been better protected" "tty: .*better protected before" 1
    grep -aq "with the saved password" "$LOG" && fail "the saved password was used" || pass "and got no password"
}
# A relay from the first port to the second, which says how each connection begins.
cat > "$W/relay.py" <<'PY'
import socket, sys, threading
listener = socket.create_server(("127.0.0.1", int(sys.argv[1])))
print("ready", flush=True)
def pump(a, b, first):
    try:
        while data := a.recv(65536):
            if first:
                print("tls" if data[0] == 0x16 else "clear", data[:4].hex(), flush=True)
                first = False
            b.sendall(data)
    except OSError:
        pass
    for s in (a, b):
        try: s.shutdown(socket.SHUT_RDWR)
        except OSError: pass
while True:
    ours, _ = listener.accept()
    theirs = socket.create_connection(("127.0.0.1", int(sys.argv[2])))
    threading.Thread(target=pump, args=(ours, theirs, True), daemon=True).start()
    threading.Thread(target=pump, args=(theirs, ours, False), daemon=True).start()
PY
case_trust() {
    identity one || return
    with_tls one disable-ticketing=on || return
    SSL_CERT_FILE=$W/one/server-cert.pem session && pass "a certificate that verifies is asked about by nobody" || return
    log_says "it is inside TLS" "the port has TLS" 1
    grep -aq "doesn't verify" "$LOG" && fail "it is said not to verify"
    close_window
    session --cert-fingerprint="$(fingerprint one)" && pass "nor is one that --cert-fingerprint names" || return
    close_window
    LOG=$W/other.log
    setsid timeout 30 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file --debug=spice --cert-fingerprint="$(printf 'ab%.0s' $(seq 32))" < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    gone 1 "--cert-fingerprint naming another"
    log_says "and says so" "isn't one --cert-fingerprint names" 1
    stop_machine
    # Every connection begins with TLS's hello, whichever channel the server wants without.
    for i in none display inputs cursor; do
        machine -spice "addr=127.0.0.1,port=$(( PORT + 100 )),tls-port=$(( PORT + 200 )),x509-dir=$W/one,disable-ticketing=on$([ $i = none ] || echo ",plaintext-channel=$i")" || return
        python3 "$W/relay.py" "$PORT" $(( PORT + 200 )) > "$W/relay-$i" &
        RELAY_PID=$!
        until_line "$W/relay-$i" "^ready" 5
        LOG=$W/mixed-$i.log
        setsid timeout 30 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file --debug=spice --cert-fingerprint="$(fingerprint one)" < /dev/null > "$LOG" 2>&1 &
        SPID=$!
        if [ $i = none ] || [ $i = cursor ]; then
            window && close_window
        else
            gone 1 "a server that wants its $i channel without TLS"
        fi
        kill "$RELAY_PID" 2> /dev/null; wait "$RELAY_PID" 2> /dev/null
        [ "$(grep -c "^tls" "$W/relay-$i")" -ge 3 ] && ! grep -q "^clear" "$W/relay-$i" && pass "$(grep -c "^tls" "$W/relay-$i") connections (without TLS wanted for: $i), each inside TLS" || { fail "connections with $i to be without TLS:"; cat "$W/relay-$i"; }
        stop_machine
    done
    machine -object secret,id=ticket,data=smoke-right -spice "addr=127.0.0.1,port=$PORT,password-secret=ticket" || return
    cp "$W/vm.rustytsc" "$W/plain.rustytsc"
    echo "spice security:i:1" >> "$W/vm.rustytsc"
    LOG=$W/required.log
    setsid timeout 30 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file --debug=spice < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    gone 1 "a port without TLS where it is required"
    log_says "and says so" "has no encryption \(TLS\) on this port" 1
    mv "$W/plain.rustytsc" "$W/vm.rustytsc"
    on_terminal save --answer "Password:" smoke-right --answer "Remember this password" y
    window && log_says "a password typed without TLS can be saved" "keyring: saved the password" 5 || return
    close_window
    on_terminal unsaid --answer "Connect anyway" n
    gone 1 "no to sending it again without TLS"
    grep -aq "with the saved password" "$LOG" && fail "the saved password was sent" || pass "and it isn't sent"
    on_terminal said --answer "Connect anyway" y
    window && log_says "sent once the user goes on" "with the saved password" 1
    close_window
}
# on_x CMD...: in the machine's own desktop, or what stands for it.
on_x() { env -u WAYLAND_DISPLAY DISPLAY=":$XD" GDK_BACKEND=x11 "$@"; }
theirs() { on_x timeout -k 1 8 python3 -I "$W/clip.py" "$@" 2> /dev/null; }
# they_copy FILE [TYPE]: the machine's clipboard holds FILE, for a minute. (After a key in
# the session's window, as somebody who copies there has just pressed one: a compositor
# lets a window take the clipboard with an input newer than the last copy only.)
they_copy() {
    kb +42 -42
    sleep 0.3
    on_x timeout -k 1 60 python3 -I "$W/clip.py" set "$@" 2> /dev/null &
    GUEST_PIDS="$GUEST_PIDS $!"
}
# comes WHAT WANTED CMD...: what CMD prints becomes WANTED within 6 s.
comes() {
    local what=$1 wanted=$2 got= i
    shift 2
    for i in $(seq 20); do got=$("$@"); [ "$got" = "$wanted" ] && break; sleep 0.3; done
    [ "$got" = "$wanted" ] && pass "$what" || fail "$what: '$(head -c 200 <<< "$got")', not '$(head -c 200 <<< "$wanted")'"
}
their_size() { on_x xrandr 2> /dev/null | sed -n 's/.*current \([0-9]*\) x \([0-9]*\).*/\1x\2/p'; }
ours() { timeout -k 1 5 wl-paste -n 2> /dev/null; }
sum() { sha256sum | cut -c1-16; }
# our_sum ARGS...: of what a paste here gets, once the clipboard is the machine's (and not
# ours still, which may hold the same).
our_sum() { timeout -k 1 5 wl-paste -l 2> /dev/null | grep -q "^application/x-rustytsc-remote-" && timeout -k 1 8 wl-paste -n "$@" 2> /dev/null | sum; }
their_sum() { theirs get "$@" | sum; }
case_agent() {
    local tool theirs
    for tool in spice-vdagentd spice-vdagent Xvnc xrandr wl-copy wl-paste; do
        command -v "$tool" > /dev/null || [ -x "/usr/sbin/$tool" ] || { echo "SKIP: the machine's agent ($tool is missing)"; return; }
    done
    cat > "$W/clip.py" <<'PY'
# The X clipboard: "set FILE [TYPE]" (until killed), "get [TYPE]"; as text without a TYPE.
import sys
import gi
gi.require_version("Gtk", "4.0"); gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, GLib, Gio, Gtk
Gtk.init()
clip = Gdk.Display.get_default().get_clipboard()
loop = GLib.MainLoop()
what, rest = sys.argv[1], sys.argv[2:]
if what == "set":
    data = open(rest[0], "rb").read()
    kinds = rest[1:] or ["text/plain;charset=utf-8", "UTF8_STRING"]
    clip.set_content(Gdk.ContentProvider.new_union([Gdk.ContentProvider.new_for_bytes(k, GLib.Bytes.new(data)) for k in kinds]))
    GLib.timeout_add_seconds(60, loop.quit)
else:
    def came(c, r):
        try:
            stream, _ = c.read_finish(r)
        except GLib.Error as e:
            print(e.message, file=sys.stderr)
            return loop.quit()
        # (Not all at once: the data comes through this same loop.)
        out = Gio.MemoryOutputStream.new_resizable()
        def done(o, r):
            o.splice_finish(r)
            sys.stdout.buffer.write(o.steal_as_bytes().get_data())
            loop.quit()
        out.splice_async(stream, Gio.OutputStreamSpliceFlags.CLOSE_TARGET, 0, None, done)
    clip.read_async(rest or ["text/plain;charset=utf-8", "UTF8_STRING"], 0, None, came)
    GLib.timeout_add_seconds(6, loop.quit)
loop.run()
PY
    sector ses-agent || return
    bare -machine pc,accel=kvm:tcg -drive "format=raw,file=$W/ses-agent.img,if=floppy" -chardev "socket,id=one,path=$W/port,server=on,wait=off" -device isa-serial,chardev=one \
        -chardev spicevmc,id=two,name=vdagent -device isa-serial,chardev=two -spice "$OPEN"
    exec 8> "$W/x-display"
    Xvnc -displayfd 8 -SecurityTypes None -rfbport $(( PORT + 300 )) -interface 127.0.0.1 -geometry 800x600 -nolisten tcp > "$W/x.log" 2>&1 &
    GUEST_PIDS=$!
    exec 8>&-
    until_line "$W/x-display" "^[0-9]+$" 10 || { fail "no X server for the agent"; tail -3 "$W/x.log"; return; }
    XD=$(cat "$W/x-display")
    # First without the agent: nothing is asked of a machine that has none.
    session || return
    grep -aq "the connection can:" "$LOG" && fail "without an agent the connection says that it can do more" || pass "without an agent there is only the picture, the keyboard and the mouse"
    # (No sound card for it: it sets the volume it is told, and here that would be ours.)
    : > "$W/uinput"
    PATH=$PATH:/usr/sbin ALSA_CONFIG_PATH=/dev/null spice-vdagentd -x -d -d -f -X -u "$W/uinput" -s "$W/port" -S "$W/agentd" > "$W/vdagentd.log" 2>&1 &
    GUEST_PIDS="$GUEST_PIDS $!"
    for i in $(seq 30); do [ -S "$W/agentd" ] && break; sleep 0.1; done
    ALSA_CONFIG_PATH=/dev/null on_x spice-vdagent -x -d -s "$W/port" -S "$W/agentd" > "$W/vdagent.log" 2>&1 &
    GUEST_PIDS="$GUEST_PIDS $!"
    until_line "$W/vdagentd.log" "guest xorg resolution" 5 || { fail "the agent didn't start"; tail -3 "$W/vdagentd.log"; return; }
    log_says "the agent comes while the session runs, and with it what it can do" "the connection can: take a new size, copy more than text" 10
    # (The window has the size of the machine's display already, so nothing was asked. The
    # agent's screen isn't that display here, as it is in a real machine.)
    swaymsg "[app_id=\"$APP_ID\"] resize set 1000 700" > /dev/null
    sleep 0.5; box
    comes "its desktop takes the window's size once that changes" "${WW}x$WH" their_size
    # Text.
    printf 'from the machine\nzwei Zeilen: ä€\U1f600' > "$W/text"
    they_copy "$W/text"
    comes "text copied in the machine is pasted here" "$(cat "$W/text")" ours
    printf 'from here\nline two: ß€\U1f600' > "$W/text2"
    wl-copy < "$W/text2"
    comes "text copied here is pasted in the machine" "$(cat "$W/text2")" theirs get
    # Much of it (the machine's one sector passes some 36 KB on in a second), and a picture.
    python3 "$ROOT/tests/smoke/clipdata.py" big "$W/all" && head -n 1500 "$W/all" > "$W/big"
    wl-copy < "$W/big"
    comes "so is a text of $(( $(wc -c < "$W/big") / 1000 )) KB" "$(sum < "$W/big")" their_sum
    python3 "$ROOT/tests/smoke/clipdata.py" png "$W/picture.png"
    wl-copy -t image/png < "$W/picture.png"
    comes "and a picture, as it was" "$(sum < "$W/picture.png")" their_sum image/png
    wl-copy "in between"
    they_copy "$W/picture.png" image/png
    comes "and one copied in the machine" "$(sum < "$W/picture.png")" our_sum -t image/png
    wl-copy "in between"
    they_copy "$W/big"
    comes "and the long text the other way" "$(sum < "$W/big")" our_sum
    grep -aqE "zwei Zeilen|line two" "$LOG" && fail "what was copied is in the log" || pass "none of what was copied is in the log"
    close_window
    # The setting off.
    echo "redirectclipboard:i:0" >> "$W/vm.rustytsc"
    session || return
    log_says "with the clipboard off, the agent still takes a size" "the connection can: take a new size$" 5
    printf 'kept here' | wl-copy
    sleep 1
    theirs="$(theirs get)"
    they_copy "$W/text"
    sleep 2
    [ "$(ours)" = "kept here" ] && [ "$theirs" != "kept here" ] && ! grep -aq "clipboard" <(grep -a "spice: " "$LOG") && pass "and nothing copied on one side reaches the other" || { fail "the clipboard is shared: '$(ours)'"; grep -a clipboard "$LOG" | tail -3; }
    close_window
}
case_ends() {
    LOG=$W/nobody.log
    setsid timeout 30 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file --debug=spice < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    gone 1 "nobody listening"
    log_says "and says so" "can't connect to 127.0.0.1:$PORT" 1
    machine -spice "$OPEN" && session || return
    stop_machine
    log_says "a machine that goes away is said to" "the server closed the connection|the connection to .* broke" 5
    gone 0 "the machine went away"
    grep -aq "shapes no longer come" "$LOG" && fail "the pointer's channel is said to have failed"
}
"case_$CASE"
stop_machine
echo "spice-smoke: done"
exit "$FAILED"
