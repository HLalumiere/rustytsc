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
#   proxy     as a file from Proxmox says it (its .vv): a ticket where the computer's name
#             goes, an HTTP proxy that knows by it where to connect and reads it from the
#             Host line, and a certificate from the file's own authority, for the file's
#             subject: every channel goes that way, and nobody is asked; a server with
#             another subject is asked about; a ticket the proxy refuses says why;
#   agent     the agent of a real system (spice-vdagentd and spice-vdagent, run here with
#             an X server of their own, the machine only passing their bytes on:
#             tests/smoke/ses-agent.S): its desktop takes the window's new size;
#             text and a picture copied on either side are pasted on the other, each
#             side's line ends its own; with "Clipboard" off nothing goes either way;
#   sound     a machine with a sound card (tests/smoke/ses-sound.S): its tone is heard at
#             the run's own sink, steady, until it stops; its volume turned down is quieter
#             there; the microphone is never opened unless the file asks for it, and then
#             only while the machine records: a tone it hears arrives in the machine;
#             "Do not play" plays nothing;
#   ends      nobody listening, and a machine that goes away: each says so;
#   back      a connection that breaks is made again: the window and the log say so, the
#             attempts go on until the server is there, and it is signed in to with nobody
#             asked, neither for the password nor about the certificate; what was typed
#             meanwhile isn't replayed, and keys arrive again; a network on which nothing
#             comes any more is noticed (in a network of the case's own, where the kernel
#             lets a user have one); a connection that the server closes ends the session, and so
#             does another viewer that takes the machine; so does a break with the setting
#             off, or after as many attempts as the file says;
#   pointers  two displays with a pointer each, of which one hides its own: the other's stays,
#             and one that moves comes back (the cards' words put in by ses-relay.py)
#   displays  a machine with two displays (tests/smoke/ses-displays.S): with "Use all my
#             monitors" each is full screen on one of two monitors here; once it has an
#             agent (as above), that is told of our two monitors, and since this machine's
#             displays don't follow, they stay as they are; a click on the second monitor
#             arrives on the second display; a monitor less switches the second off, and
#             back on; a break while the layout is on its way gives it its time again. In one window both are side by side without an agent, and with one
#             the first is alone;
#   folders   none is shared unless the file says so; a folder it names is listed, read and
#             written from the machine, and nothing beside it (tests/smoke/webdav.py stands
#             in for spice-webdavd); two are a folder each, and what is made for that goes
#             with the session; the channel taken out of the machine leaves the session be;
#   files     files copied here stay here until Ctrl+V or Shift+Insert is pressed in the
#             session; then the machine's agent (as above) has them, once and as they are;
#             not once something newer was copied in the machine; a folder is refused;
#   socket    a machine's socket on this computer (spice+unix://), and one that isn't there;
#   packing   the server is asked for the compression and the video codec the file names;
#   tunnel    through a stand-in for ssh (tests/smoke/fake-ssh.py): its questions, a port
#             without and with TLS and one nobody listens on, a tunnel that breaks, and an
#             ssh that makes none; and with the helper beside the server: it runs, tells the
#             server that the connection is slow, and ends; killed, the session comes back;
#             without Perl or awk there, or
#             where no command may be run, the session goes without it.
#
# USB devices are tried by hand, with the library's own emulated one and nothing of this
# computer's: crates/spice/src/session.rs, a_usb_device_is_handed_over.
#
# Usage: scripts/spice-smoke.sh [CASE...]   (all; they don't meet, and run at once)
#   Build first: scripts/cargo.sh build -p rustytsc --bins -p rustytsc-session.
#   window    a window of the app: the machine's desktop takes the size the connection asks
#             for once its agent is there (needs the app too: -p rustytsc --bins).
#   Logs in /tmp/rt-spice-smoke/CASE (SMOKE_DIR). Needs QEMU with its SPICE module
#   (Ubuntu: qemu-system-x86, qemu-system-modules-spice), spice-client-glib, gcc and openssl; the
#   case agent also spice-vdagent, Xvnc, xrandr, wl-clipboard and Python with GTK 4, sound
#   PipeWire with WirePlumber, pipewire-pulse and pw-cat.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# (A machine or a viewer that crashes here leaves no core, and no notice on the desktop.)
prlimit --core=1:1 --pid $$
BASE=${SMOKE_DIR:-/tmp/rt-spice-smoke}
ALL="console shm tablet ticket tls trust agent ends proxy sound back displays pointers folders files socket packing tunnel window"
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    for tool in qemu-system-x86_64 gcc ld swaymsg python3 grim openssl; do command -v "$tool" > /dev/null || { echo "spice-smoke: $tool is missing"; exit 2; }; done
    [[ "$(qemu-system-x86_64 -machine none -spice help 2>&1)" == *port=* ]] || { echo "spice-smoke: this QEMU has no SPICE"; exit 2; }
    [ $# = 0 ] && set -- $ALL
    rm -rf "$BASE"
    mkdir -m 700 "$BASE" || { echo "can't make $BASE afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }
    # The one that listens to the timing of sound goes last, with the computer to itself.
    if [ $# -gt 1 ] && [[ " $* " == *" sound "* ]]; then
        others=(); for c in "$@"; do [ "$c" = sound ] || others+=("$c"); done
        set -- "${others[@]}" sound
    fi
    pids=()
    trap 'kill "${pids[@]}" 2> /dev/null; wait; exit 130' INT TERM HUP
    for c in "$@"; do
        [[ " $ALL " == *" $c "* ]] || { echo "spice-smoke: no case $c ($ALL)"; exit 2; }
        [ "$c" = sound ] && [ "${#pids[@]}" -gt 0 ] && wait "${pids[@]}"
        # (A network that can be taken away.)
        own=()
        [ "$c" = back ] && unshare -Un --map-current-user --keep-caps ip link set lo up 2> /dev/null && own=(env OWN_NETWORK=1 unshare -Un --map-current-user --keep-caps)
        "${own[@]}" bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$c" > "$BASE/$c.out" 2>&1 &
        pids+=($!)
    done
    rc=0
    for i in "${!pids[@]}"; do
        wait "${pids[$i]}" || rc=1
        c=${*:$(( i + 1 )):1}
        grep -aE "^(PASS|FAIL|SKIP):" "$BASE/$c.out" | sed "s/: /: $c: /"
        # (A case that found nothing to check hasn't passed.)
        grep -aqE "^(PASS|FAIL|SKIP):" "$BASE/$c.out" || { echo "FAIL: $c: it checked nothing"; rc=1; }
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
# (Below the ports the system gives to connections that go out: one of those could be ours.)
PORT=24000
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
    smoke_term "^$BIN/rustytsc "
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
# (Once it stands still: under load it is placed after it first shows.)
box() {
    local before=none now
    for _ in $(seq 20); do
        measure; now="$WX $WY $WW $WH"
        [ "$now" = "$before" ] && return
        before=$now; sleep 0.2
    done
}
measure() { read -r WX WY WW WH <<< "$(swaymsg -t get_tree | python3 "$W/wins.py" "$APP_ID" | head -1)"; }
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
    until_line "$LOG" "signed in to the remote computer" 30 || { fail "no picture"; tail -5 "$LOG"; return 1; }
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
    # (Of the library's WebDAV server, with a GLib newer than it: it answers all the same.)
    local grave; grave=$(grep -a -E "panicked|${GRAVE-CRITICAL}" "$LOG" | grep -av "etag" | head -1)
    [ -n "$grave" ] && fail "in the log: $grave"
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
    # (The window a moment after the desktop: what aims at a place in it waits for that.)
    for i in $(seq 30); do box; [ "$WW $WH" = "720 400" ] && break; sleep 0.1; done
    [ "$WW $WH" = "720 400" ] && pass "the window too" || fail "the window stays ${WW}x$WH"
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
    # (GStreamer reads its plugins here the first time, on a disk so slow that it takes longer
    # than a picture may: the machine isn't to be kept waiting by it.)
    local scanner
    scanner=$(ls "$(pkg-config --variable=pluginscannerdir gstreamer-1.0 2> /dev/null)"/gst-plugin-scanner /usr/lib/*/gstreamer1.0/gstreamer-1.0/gst-plugin-scanner /usr/lib*/gstreamer-1.0/gst-plugin-scanner /usr/libexec/gstreamer-1.0/gst-plugin-scanner 2> /dev/null | head -1)
    if [ -n "$scanner" ]; then
        printf '#!/bin/bash\nsleep 11\nexec "%s" "$@"\n' "$scanner" > "$W/scanner"
        chmod +x "$W/scanner"
        export GST_PLUGIN_SCANNER=$W/scanner
    fi
    machine -spice "$OPEN" && session --renderer=shm || return
    unset GST_PLUGIN_SCANNER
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
    python3 "$ROOT/tests/smoke/pty-run.py" "$LOG" "${PTY_SECS:-40}" "$@" -- "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file --debug=spice &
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
            # (On a busy machine spice-client-glib 0.42 complains of itself, one time in
            # five, when a server cuts a channel off: measured 2026-12-29.)
            GRAVE=panicked gone 1 "a server that wants its $i channel without TLS"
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
case_socket() {
    machine -spice "unix=on,addr=$W/vm.sock,disable-ticketing=on" || return
    sed -i "s|^full address.*|full address:s:spice+unix://$W/vm.sock|" "$W/vm.rustytsc"
    session || return
    pass "a machine's socket on this computer shows its screen"
    grep -aqi "not encrypted\|isn't encrypted" "$LOG" && fail "it is called unencrypted" || pass "and nothing is said of encryption, for nothing leaves the computer"
    close_window
    # No socket there.
    sed -i "s|^full address.*|full address:s:spice+unix://$W/none.sock|" "$W/vm.rustytsc"
    timeout 20 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file < /dev/null > "$W/none.log" 2>&1
    grep -aq "can't connect to $W/none.sock" "$W/none.log" && pass "one that isn't there is named" || fail "without a socket: $(tail -2 "$W/none.log")"
}
case_packing() {
    # (The server says in its debug log what it is asked for; what it sent, the session counts.)
    export G_MESSAGES_DEBUG=Spice
    machine -spice "$OPEN,image-compression=auto_glz,streaming-video=all" || return
    unset G_MESSAGES_DEBUG
    echo "spice compression:s:off" >> "$W/vm.rustytsc"
    echo "spice video codec:s:vp8" >> "$W/vm.rustytsc"
    session || return
    log_file_says() { until_line "$TRACE" "$2" 5 && pass "$1" || { fail "$1: the server doesn't say it"; grep -ai "prefer\|codec" "$TRACE" | tail -5; }; }
    log_file_says "the server is asked for no compression" "[Ss]etting preferred compression to off"
    grep -aq "can't be asked" "$LOG" && fail "the server is said to have no choice: $(grep -a "can't be asked" "$LOG" | head -1)" || pass "and for the codec, without a complaint"
    close_window
    stop_machine
    # A machine that plays a film as we come (tests/compare/film.S, frames of noise): asked too
    # early, the server crashes.
    gcc -c -m32 "$ROOT/tests/compare/film.S" -o "$W/film.o" && ld -m elf_i386 -Ttext 0x7c00 --oformat binary "$W/film.o" -o "$W/film.img" || { fail "the film didn't build"; return; }
    head -c $(( 1280 * 720 * 4 * 8 )) /dev/urandom > "$W/film.raw"
    export G_MESSAGES_DEBUG=Spice
    bare -machine pc,accel=kvm:tcg -m 128 -drive "format=raw,file=$W/film.img,if=floppy" -device "loader,file=$W/film.raw,addr=0x1000000,force-raw=on" \
        -device "loader,addr=0xfffff0,data=8,data-len=4" -spice "$OPEN,streaming-video=all"
    unset G_MESSAGES_DEBUG
    until_line "$TRACE" "display_channel_init_stream" 15 || { fail "the machine plays nothing as a video"; tail -3 "$TRACE"; return; }
    session || { kill -0 "$QEMU_PID" 2> /dev/null || fail "the machine's QEMU crashed"; return; }
    log_file_says "a machine that plays a film is asked as well" "Preferred video-codecs: gstreamer:vp8"
    sleep 1
    kill -0 "$QEMU_PID" 2> /dev/null && pass "and goes on" || fail "the machine's QEMU crashed"
    close_window
    rm -f "$W/film.raw"
}
ssh_stands_in() {
    mkdir -p "$W/bin" && ln -sf "$ROOT/tests/smoke/fake-ssh.py" "$W/bin/ssh"
    export PATH="$W/bin:$PATH" FAKE_SSH_LOG=$W/ssh.log
    : > "$FAKE_SSH_LOG"
}
case_tunnel() {
    local left
    ssh_stands_in
    machine -spice "$OPEN" || return
    sed -i "s|^full address.*|full address:s:spice://localhost:$PORT|" "$W/vm.rustytsc"
    echo "rustytsc ssh tunnel:s:ada@lab:2222" >> "$W/vm.rustytsc"
    # (Passwords of this test's own.)
    export FAKE_SSH_NEW=1 FAKE_SSH_PASSWORD=smoke-tunnel
    on_terminal asked --answer "Connect?" y --answer "password:" smoke-other --answer "password:" smoke-tunnel
    window && pass "through the tunnel, once ssh's questions are answered" || return
    grep -q -- "-p 2222 -l ada -- lab$" "$FAKE_SSH_LOG" && pass "ssh is told the computer, the port and the user" || { fail "ssh was told:"; cat "$FAKE_SSH_LOG"; }
    [ "$(grep -c "^mode 0o700" "$FAKE_SSH_LOG")" = 1 ] && pass "the socket's folder is this user's alone" || fail "the socket's folder: $(grep ^mode "$FAKE_SSH_LOG")"
    log_says "a password that ssh doesn't take is asked for again" "tty: .*not accepted" 1
    grep -aqi "not encrypted" "$LOG" && fail "it is called unencrypted" || pass "and nothing is said of encryption: the tunnel ends on the server's computer"
    grep -aqE "smoke-(tunnel|other)" <(grep -av "^tty: " "$W"/*.log) && fail "the password is in a log" || pass "the password is in no log of ours"
    close_window
    sleep 0.3
    kill -0 "$(awk '/^pid/ { p = $2 } END { print p }' "$FAKE_SSH_LOG")" 2> /dev/null && fail "ssh still runs after the session" || pass "ssh ends with the session"
    left=$(ls -d "$XDG_RUNTIME_DIR"/rustytsc-ssh-* 2> /dev/null)
    [ -z "$left" ] && pass "and leaves nothing behind" || fail "left behind: $left"
    # A tunnel that breaks: the session comes back through a new one.
    unset FAKE_SSH_NEW FAKE_SSH_PASSWORD
    session || return
    kill "$(awk '/^pid/ { p = $2 } END { print p }' "$FAKE_SSH_LOG")"
    log_says "a tunnel that breaks is made again" "^reconnected" 20
    [ "$(grep -c "^args" "$FAKE_SSH_LOG")" = 3 ] && pass "by one more ssh" || fail "$(grep -c "^args" "$FAKE_SSH_LOG") times ssh"
    close_window
    sed 's|^full address.*|full address:s:spice://localhost:1|' "$W/vm.rustytsc" > "$W/none.rustytsc"
    timeout 20 "$BIN/rustytsc-session" "$W/none.rustytsc" --trust-file < /dev/null > "$W/none.log" 2>&1
    grep -aq "localhost:1 (through ada@lab:2222): ada@lab:2222 can't connect to it: Connection refused" "$W/none.log" && pass "a port nobody listens on is said, and by whom" || fail "without a server: $(tail -2 "$W/none.log")"
    FAKE_SSH_PASSWORD=x timeout 20 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file < /dev/null > "$W/nobody.log" 2>&1
    [ $? != 0 ] && ! grep -aq "signed in" "$W/nobody.log" && pass "with nobody to answer ssh, it ends" || fail "with nobody to answer: $(tail -2 "$W/nobody.log")"
    # (In well under the time that would mean it waits for ever.)
    FAKE_SSH_UNMADE=1 timeout 10 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file < /dev/null > "$W/unmade.log" 2>&1
    grep -aq "no SSH tunnel through ada@lab:2222: Could not request local forwarding" "$W/unmade.log" && pass "an ssh that makes no socket is said, and not waited for" || fail "without a socket: $(tail -2 "$W/unmade.log")"
    # The helper beside the server.
    beside() { pgrep -fc "^bash -s localhost $PORT\$"; }
    stop_machine
    export G_MESSAGES_DEBUG=Spice
    machine -spice "$OPEN" || return
    unset G_MESSAGES_DEBUG
    cp "$W/vm.rustytsc" "$W/plain.rustytsc"
    echo "rustytsc ssh helper:i:1" >> "$W/vm.rustytsc"
    session || return
    [ "$(beside)" -gt 0 ] && pass "with the helper, it runs beside the server" || fail "no helper runs"
    grep -aq "net test: .*LOW BANDWIDTH" "$TRACE" && pass "and the server takes the connection for a slow one" || fail "with the helper: $(grep -a "net test" "$TRACE" | tail -1)"
    G=$(mark "$SERIAL")
    kb +31 -31
    until_bytes k "1f 9f" "a key arrives, and the picture goes on"
    close_window
    # One that is killed, while the machine and ssh go on.
    session || return
    pkill -KILL -f "^bash -s localhost $PORT\$"
    log_says "a helper that is killed doesn't end the session" "^reconnected" 20
    grep -aq "the helper on ada@lab:2222 ended: the session goes on without it" "$LOG" && [ "$(beside)" = 0 ] && pass "which goes on without it" || fail "after the helper: $(grep -a "^ssh" "$LOG")"
    close_window
    sleep 0.5
    [ "$(beside)" = 0 ] && pass "and it ends with the session" || fail "the helper still runs"
    sed 's|^full address.*|full address:s:spice://localhost:1|' "$W/vm.rustytsc" > "$W/none.rustytsc"
    timeout 20 "$BIN/rustytsc-session" "$W/none.rustytsc" --trust-file < /dev/null > "$W/none.log" 2>&1
    grep -aq "ada@lab:2222 can't connect to it: Connection refused" "$W/none.log" && pass "a port nobody listens on is said as without it" || fail "with the helper, without a server: $(tail -2 "$W/none.log")"
    local tool
    mkdir -p "$W/few" && for tool in bash tee cat; do ln -sf "/usr/bin/$tool" "$W/few/$tool"; done
    export FAKE_SSH_FEW="$W/few"
    session || return
    grep -aq "the helper can't run on ada@lab:2222" "$LOG" && [ "$(beside)" = 0 ] && pass "without Perl or awk there, the session goes without it" || fail "without Perl or awk: $(grep -a "^ssh" "$LOG")"
    close_window
    unset FAKE_SSH_FEW
    export FAKE_SSH_NOSHELL=1
    session || return
    grep -aq "the helper can't run on ada@lab:2222" "$LOG" && pass "and so where no command may be run" || fail "without commands: $(grep -a "^ssh" "$LOG")"
    close_window
    unset FAKE_SSH_NOSHELL
    cp "$W/plain.rustytsc" "$W/vm.rustytsc"
    # Someone else's file: no ssh is started.
    : > "$FAKE_SSH_LOG"
    python3 "$ROOT/tests/smoke/pty-run.py" "$W/else.log" 20 --answer "Connect to" n -- "$BIN/rustytsc-session" "$W/vm.rustytsc"
    grep -aq "SSH tunnel, not used from this file: ada@lab:2222" "$W/else.log" && [ ! -s "$FAKE_SSH_LOG" ] && pass "a file from elsewhere gets no tunnel, and that is said" || fail "a file from elsewhere: $(tail -8 "$W/else.log")"
    stop_machine
    identity one || return
    machine -spice "addr=127.0.0.1,tls-port=$PORT,x509-dir=$W/one,disable-ticketing=on" || return
    timeout 20 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file < /dev/null > "$W/tls.log" 2>&1
    grep -aq "through an SSH tunnel only a port without TLS can be used" "$W/tls.log" && pass "a port with TLS can't be used through one, and that is said" || fail "a port with TLS: $(tail -2 "$W/tls.log")"
}
# The programs of the machine that copy and paste.
clip_program() {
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
}
case_files() {
    local tool
    for tool in spice-vdagentd spice-vdagent Xvnc wl-copy; do
        command -v "$tool" > /dev/null || [ -x "/usr/sbin/$tool" ] || { echo "SKIP: pasting files ($tool is missing)"; return; }
    done
    sector ses-agent || return
    bare -machine pc,accel=kvm:tcg -drive "format=raw,file=$W/ses-agent.img,if=floppy" -chardev "socket,id=one,path=$W/port,server=on,wait=off" -device isa-serial,chardev=one \
        -chardev spicevmc,id=two,name=vdagent -device isa-serial,chardev=two -spice "$OPEN"
    clip_program
    x_server || return
    session || return
    agent_up || return
    log_says "the agent is there" "the connection can: .*copy more than text" 10
    mkdir -p "$W/here/folder"
    printf 'the first' > "$W/here/one file.txt"
    head -c 20000 /dev/urandom > "$W/here/two.bin"
    printf 'file://%s\r\n' "$W/here/one%20file.txt" "$W/here/two.bin" "$W/here/folder" | wl-copy -t text/uri-list
    sleep 1.5
    [ -z "$(ls "$W/received")" ] && pass "copying files here sends nothing by itself" || fail "files were sent without a paste: $(ls "$W/received")"
    kb +47 -47
    sleep 0.5
    grep -aq "pasting .* files" "$LOG" && fail "a V alone pastes" || pass "nor does a V alone"
    kb +29 m4 +47 -47 m0 -29
    log_says "Ctrl+V sends the files, and not the folder" "pasting 2 files into the remote computer .20009 bytes." 5
    log_says "which arrive" "clipboard: the files are there" 20
    [ "$(cat "$W/received/one file.txt")" = "the first" ] && cmp -s "$W/here/two.bin" "$W/received/two.bin" && pass "as they were" || fail "received: $(ls -l "$W/received")"
    [ "$(ls "$W/received" | wc -l)" = 2 ] && pass "once each" || fail "received: $(ls "$W/received")"
    # Something newer on the machine's clipboard is what a paste there means.
    printf 'newer' > "$W/newer"
    they_copy "$W/newer"
    comes "text copied in the machine takes the files' place" "newer" ours
    kb +29 m4 +47 -47 m0 -29
    sleep 1
    [ "$(grep -ac "pasting .* files" "$LOG")" = 1 ] && pass "and a paste then sends no files" || fail "the files were sent again"
    printf 'file://%s\r\n' "$W/here/folder" | wl-copy -t text/uri-list
    sleep 1
    kb +42 m1 +110 -110 m0 -42
    log_says "a folder alone is refused in words" "pasting files failed: only files can be sent, not folders" 5
    grep -aqE "one file|two.bin" "$LOG" && fail "a file's name is in the log" || pass "no file's name is in the log"
    close_window
}
# cursor N WHAT...: display N's card says so of its pointer: a shape of 16x16 (its colour, as
# red green blue), a move, or that it is hidden.
cursor() {
    local n=$1 m; shift
    m=$(mark "$W/relay.log")
    echo "cursor:$n:$(python3 - "$@" <<'PY'
import struct, sys
what = sys.argv[1]
if what == "shape":
    r, g, b = map(int, sys.argv[2:5])
    # Its place, that it shows, no flags; its number, the kind (alpha), its size and point.
    body = struct.pack("<hhBHQBHHHH", 5, 5, 1, 0, 0, 0, 16, 16, 0, 0) + bytes((b, g, r, 255)) * 256
    kind = 103
elif what == "move":
    kind, body = 104, struct.pack("<hh", 6, 6)
else:
    kind, body = 105, b""
print((struct.pack("<HI", kind, len(body)) + body).hex())
PY
)" >&8
    until_line "$W/relay.log" "^cursor $n\$" 5 "$m" || fail "the relay sent nothing for display $n: $(tail -1 "$W/relay.log")"
}
# shown WHAT LAST NEWS: the last word on the pointer since M is LAST, and there were NEWS.
shown() {
    sleep 0.4
    local all; all=$(since "$LOG" "$M" | grep -a "^cursor: .* s: \(show\|the server\)")
    [ "$(tail -1 <<< "$all" | sed 's/.* s: //')" = "$2" ] && [ "$(grep -c . <<< "$all")" = "$3" ] && pass "$1" || fail "$1: ${all:-nothing was said of it}"
}
case_pointers() {
    local rp=$(( PORT + 100 )) red="255 0 0" blue="0 0 255" hides="the server hides the pointer"
    sector ses-displays || return
    # (Neither card says anything of a pointer: what they say is put in on the way, as two QXL
    # cards were seen to under Windows.)
    bare -machine pc,accel=kvm:tcg -device secondary-vga -drive "format=raw,file=$W/ses-displays.img,if=floppy" -spice "$OPEN"
    sleep 1
    mkfifo "$W/relay-in"
    python3 "$ROOT/tests/smoke/ses-relay.py" "$rp" "$PORT" < "$W/relay-in" > "$W/relay.log" 2>&1 &
    RELAY_PID=$!
    exec 8> "$W/relay-in"
    until_line "$W/relay.log" "^listening" 5 || { fail "no relay"; return; }
    printf 'full address:s:spice://127.0.0.1:%s\nscreen mode id:i:1\n' "$rp" > "$W/vm.rustytsc"
    session --debug=cursor || return
    sleep 0.7; box
    DW=1824 DH=600
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(at 400 250) 272 0
    M=$(mark "$LOG"); cursor 0 shape $red
    shown "a display's pointer shows" "show 0, shown" 1
    M=$(mark "$LOG"); cursor 1 shape $blue; cursor 1 hide; cursor 1 move; cursor 1 hide
    shown "another display that is given a shape and hides it takes nothing away, nor for a moment" "" 0
    grim -c -t ppm -o HEADLESS-1 "$W/pointer.ppm"
    near "the first one's is seen" pointer "$(at 403 253) $(at 411 261)" "$red"
    M=$(mark "$LOG"); cursor 0 hide
    shown "with both hidden, none shows" "$hides" 1
    M=$(mark "$LOG"); cursor 1 move
    shown "a display whose pointer moves shows it again, with its own shape" "show 1, shown" 1
    M=$(mark "$LOG"); cursor 1 hide; cursor 0 move
    shown "and so does the first" "show 0, shown" 2
    M=$(mark "$LOG"); cursor 0 shape $blue
    shown "a new shape there is taken" "show 0, shown" 1
    sleep 0.2
    grim -c -t ppm -o HEADLESS-1 "$W/pointer.ppm"
    near "and seen" pointer "$(at 403 253) $(at 411 261)" "$blue"
    close_window
    kill "$RELAY_PID"; RELAY_PID=
}
case_folders() {
    dav() { timeout 10 python3 -I "$ROOT/tests/smoke/webdav.py" "$W/port" "$@" 2>&1; }
    sector ses-agent || return
    bare -machine pc,accel=kvm:tcg -drive "format=raw,file=$W/ses-agent.img,if=floppy" -chardev "socket,id=one,path=$W/port,server=on,wait=off" -device isa-serial,chardev=one \
        -chardev spiceport,id=two,name=org.spice-space.webdav.0 -device isa-serial,chardev=two -spice "$OPEN"
    mkdir -p "$W/a/shared" "$W/b/other" "$W/run"
    printf 'from here' > "$W/a/shared/note.txt"
    printf 'the other' > "$W/b/other/b.txt"
    # None is shared unless the file says so.
    session || return
    sleep 1
    grep -aq "shared folders" "$LOG" && fail "the channel for folders is open" || pass "no folder is shared unless asked for"
    close_window
    echo "drivestoredirect:s:$W/a/shared" >> "$W/vm.rustytsc"
    session || return
    log_says "the machine's side has the channel" "the machine can open the shared folders" 5
    comes "it lists the folder" "note.txt" dav list /
    comes "reads a file" "from here" dav get /note.txt
    comes "and writes one" "201" dav put /back.txt "from the machine"
    [ "$(cat "$W/a/shared/back.txt" 2> /dev/null)" = "from the machine" ] && pass "which is here" || fail "back.txt here: $(ls "$W/a/shared")"
    [[ "$(dav get /../../b/other/b.txt)" =~ ^[45] ]] && pass "nothing beside the folder can be read" || fail "a file outside was read: $(dav get /../../b/other/b.txt)"
    close_window
    # (libphodav follows no links since 3.1: with several, each is attached as it is.)
    mkdir -p "$W/c/shared"; printf 'its twin' > "$W/c/shared/c.txt"
    sed -i "s|^drivestoredirect.*|drivestoredirect:s:$W/a/shared;more($W/b/other);$W/c/shared|" "$W/vm.rustytsc"
    session || return
    log_says "with two folders" "the machine can open the shared folders" 5
    comes "it has one for each" "more shared shared (2)" eval 'dav list / | tr "\n" " " | sed "s/ $//"'
    comes "with its files" "from here" dav get /shared/note.txt
    comes "one of another name is in a folder of that name" "the other" dav get /more/other/b.txt
    comes "as is a second of one name" "its twin" dav get "/shared (2)/shared/c.txt"
    comes "it writes to them too" "201" dav put /more/other/new.txt "x"
    [ -e "$W/b/other/new.txt" ] && pass "to the folder itself" || fail "new.txt isn't in the folder"
    close_window
    [ -e "$W/b/other/b.txt" ] && pass "the folders are as they were" || fail "a shared folder's file is gone"
    # The channel alone goes: its device is taken out of the running machine.
    stop_machine
    bare -device virtio-serial -chardev spiceport,id=two,name=org.spice-space.webdav.0 -device virtserialport,chardev=two,id=port,name=org.spice-space.webdav.0 \
        -qmp "unix:$W/qmp,server=on,wait=off" -spice "$OPEN"
    sleep 1
    session || return
    M=$(mark "$LOG")
    timeout 10 python3 -I - "$W/qmp" <<'PY' > "$W/qmp.log" 2>&1
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); f = s.makefile("rw")
f.readline()
events = []
def heard():
    answer = json.loads(f.readline())
    if "event" in answer:
        events.append(answer["event"])
    return answer
def do(what, **arguments):
    f.write(json.dumps({"execute": what, "arguments": arguments}) + "\n"); f.flush()
    while "event" in (answer := heard()):
        pass
    print(answer)
do("qmp_capabilities"); do("device_del", id="port")
# (It goes a moment later, and its other end is busy until then.)
while "DEVICE_DELETED" not in events:
    heard()
do("chardev-remove", id="two")
PY
    grep -q error "$W/qmp.log" && fail "the device stays: $(cat "$W/qmp.log")"
    log_says "folders whose channel goes are said to be gone" "the machine no longer opens the shared folders" 5 "$M"
    sleep 2
    kill -0 "$SPID" 2> /dev/null && pass "and the session stays" || fail "the session ended with it: $(tail -1 "$LOG")"
    close_window
}
# x_server: the machine's own X server, for its agent.
x_server() {
    exec 8> "$W/x-display"
    Xvnc -displayfd 8 -SecurityTypes None -rfbport $(( PORT + 300 )) -interface 127.0.0.1 -geometry 800x600 -nolisten tcp > "$W/x.log" 2>&1 &
    GUEST_PIDS="${GUEST_PIDS:-} $!"
    exec 8>&-
    until_line "$W/x-display" "^[0-9]+$" 10 || { fail "no X server for the agent"; tail -3 "$W/x.log"; return 1; }
    XD=$(cat "$W/x-display")
}
# agent_up: the agent of a real system, at the machine's serial port.
agent_up() {
    local i
    # (No sound card for it: it sets the volume it is told, and here that would be ours.)
    : > "$W/uinput"
    mkdir -p "$W/received"
    PATH=$PATH:/usr/sbin ALSA_CONFIG_PATH=/dev/null spice-vdagentd -x -d -d -f -X -u "$W/uinput" -s "$W/port" -S "$W/agentd" > "$W/vdagentd.log" 2>&1 &
    GUEST_PIDS="$GUEST_PIDS $!"
    for i in $(seq 30); do [ -S "$W/agentd" ] && break; sleep 0.1; done
    ALSA_CONFIG_PATH=/dev/null on_x spice-vdagent -x -d -o 0 -f "$W/received" -s "$W/port" -S "$W/agentd" > "$W/vdagent.log" 2>&1 &
    GUEST_PIDS="$GUEST_PIDS $!"
    until_line "$W/vdagentd.log" "guest xorg resolution" 5 || { fail "the agent didn't start"; tail -3 "$W/vdagentd.log"; return 1; }
}
case_agent() {
    local tool theirs
    for tool in spice-vdagentd spice-vdagent Xvnc xrandr wl-copy wl-paste; do
        command -v "$tool" > /dev/null || [ -x "/usr/sbin/$tool" ] || { echo "SKIP: the machine's agent ($tool is missing)"; return; }
    done
    clip_program
    sector ses-agent || return
    bare -machine pc,accel=kvm:tcg -drive "format=raw,file=$W/ses-agent.img,if=floppy" -chardev "socket,id=one,path=$W/port,server=on,wait=off" -device isa-serial,chardev=one \
        -chardev spicevmc,id=two,name=vdagent -device isa-serial,chardev=two -spice "$OPEN"
    x_server || return
    # First without the agent: nothing is asked of a machine that has none.
    session || return
    grep -aq "the connection can:" "$LOG" && fail "without an agent the connection says that it can do more" || pass "without an agent there is only the picture, the keyboard and the mouse"
    agent_up || return
    log_says "the agent comes while the session runs, and with it what it can do" "the connection can: take a new size, take several monitors, copy more than text" 10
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
    log_says "with the clipboard off, the agent still takes a size" "the connection can: take a new size, take several monitors$" 5
    printf 'kept here' | wl-copy
    sleep 1
    theirs="$(theirs get)"
    they_copy "$W/text"
    sleep 2
    [ "$(ours)" = "kept here" ] && [ "$theirs" != "kept here" ] && ! grep -aq "clipboard" <(grep -a "spice: " "$LOG") && pass "and nothing copied on one side reaches the other" || { fail "the clipboard is shared: '$(ours)'"; grep -a clipboard "$LOG" | tail -3; }
    close_window
}
case_window() {
    local tool app i
    for tool in spice-vdagentd spice-vdagent Xvnc xrandr; do
        command -v "$tool" > /dev/null || [ -x "/usr/sbin/$tool" ] || { echo "SKIP: the machine's agent ($tool is missing)"; return; }
    done
    [ -x "$BIN/rustytsc" ] || { fail "the app is missing: scripts/cargo.sh build -p rustytsc --bins"; return; }
    sector ses-agent || return
    bare -machine pc,accel=kvm:tcg -drive "format=raw,file=$W/ses-agent.img,if=floppy" -chardev "socket,id=one,path=$W/port,server=on,wait=off" -device isa-serial,chardev=one \
        -chardev spicevmc,id=two,name=vdagent -device isa-serial,chardev=two -spice "$OPEN"
    x_server || return
    printf 'desktopwidth:i:1200\ndesktopheight:i:700\n' >> "$W/vm.rustytsc"
    LOG=$W/app.log
    mkdir -p "$W/config" "$W/data"
    env XDG_CONFIG_HOME="$W/config" XDG_DATA_HOME="$W/data" GDK_BACKEND=wayland setsid timeout 60 "$BIN/rustytsc" --new-instance \
        --session-binary="$BIN/rustytsc-session" --session-output=inherit --connect-untrusted "$W/vm.rustytsc" < /dev/null > "$LOG" 2>&1 &
    app=$!
    log_says "the app's window has room for the size asked for" "^connecting to .*\(1200x700\)" 20
    log_says "and the machine's picture comes" "session 1: connected" 20
    agent_up || return
    comes "with its agent there, the machine's desktop takes that size" "1200x700" their_size
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null
    for i in $(seq 100); do kill -0 "$app" 2> /dev/null || break; sleep 0.1; done
    kill -0 "$app" 2> /dev/null && { fail "the app still runs 10 s after its window closed"; smoke_term "^$BIN/rustytsc "; } || pass "closing the window ends it"
}
# node NAME SUBJECT: a certificate for SUBJECT (openssl's /O=…) from the authority in ca/.
node() {
    mkdir "$W/$1"
    openssl req -newkey rsa:2048 -nodes -subj "$2" -keyout "$W/$1/server-key.pem" -out "$W/$1/req.pem" 2> /dev/null \
        && openssl x509 -req -in "$W/$1/req.pem" -CA "$W/ca/server-cert.pem" -CAkey "$W/ca/server-key.pem" -CAcreateserial -days 2 -out "$W/$1/server-cert.pem" 2> /dev/null \
        || { fail "openssl made no certificate"; return 1; }
    cp "$W/ca/server-cert.pem" "$W/$1/ca-cert.pem"
}
case_proxy() {
    local ticket=pvespiceproxy:6b347ed0:100:pve:61000::00112233445566778899aabbccddeeff00112233 i n
    identity ca && node one "/OU=PVE Cluster Node/O=Proxmox Virtual Environment/CN=node.test" && node two "/CN=other.test" || return
    cat > "$W/proxy.py" <<'PY'
# proxy.py PORT TO TICKET: connects who names TICKET in the Host line to TO, as Proxmox's.
import socket, sys, threading
listener = socket.create_server(("127.0.0.1", int(sys.argv[1])))
def copy(a, b):
    try:
        while data := a.recv(65536):
            b.sendall(data)
    except OSError:
        pass
    for s in (a, b):
        try: s.shutdown(socket.SHUT_RDWR)
        except OSError: pass
def serve(client):
    asked = b""
    while not asked.endswith(b"\r\n\r\n"):
        more = client.recv(1)
        if not more: return
        asked += more
    lines = asked.decode().split("\r\n")
    host = [l.split(":", 1)[1].strip() for l in lines if l.lower().startswith("host:")]
    good = lines[0].startswith("CONNECT ") and host == [sys.argv[3] + ":61000"]
    print("connected" if good else "refused", flush=True)
    if not good:
        client.sendall(b"HTTP/1.0 401 invalid ticket\r\nContent-Length: 14\r\n\r\ninvalid ticket"); client.close(); return
    server = socket.create_connection(("127.0.0.1", int(sys.argv[2])))
    client.sendall(b"HTTP/1.0 200 OK\r\n\r\n")
    threading.Thread(target=copy, args=(server, client), daemon=True).start()
    copy(client, server)
while True:
    threading.Thread(target=serve, args=(listener.accept()[0],), daemon=True).start()
PY
    python3 "$W/proxy.py" $(( PORT + 100 )) "$PORT" "$ticket" > "$W/proxy.out" 2>&1 &
    PROXY_PID=$!
    for i in $(seq 50); do ss -ltn | grep -q ":$(( PORT + 100 )) " && break; sleep 0.1; done
    from_proxmox() {
        printf 'full address:s:spice://[%s]:61000\nspice proxy:s:http://127.0.0.1:%s\nspice ca:s:%s\nspice host subject:s:%s\nspice security:i:1\nscreen mode id:i:1\n' \
            "$1" $(( PORT + 100 )) "$(awk '{ printf "%s\\n", $0 }' "$W/ca/server-cert.pem")" "OU=PVE Cluster Node,O=Proxmox Virtual Environment,CN=node.test" > "$W/vm.rustytsc"
    }
    from_proxmox "$ticket"
    with_tls one disable-ticketing=on || { kill "$PROXY_PID"; return; }
    if session; then
        pass "a machine behind a proxy, its certificate from the file's authority: nobody is asked"
        log_says "it is named for the machine" "connecting to machine 100 on pve" 1
        grep -aq "doesn't verify\|chain verification" "$LOG" && fail "the certificate is said not to verify" || pass "nothing is said against the certificate"
        n=$(grep -c connected "$W/proxy.out")
        [ "$n" -ge 5 ] && ! grep -q refused "$W/proxy.out" && pass "every channel goes through the proxy ($n connections)" || fail "through the proxy: $(sort "$W/proxy.out" | uniq -c | tr '\n' ' ')"
        G=$(mark "$SERIAL")
        kb +30 -30
        until_bytes k "1e 9e" "a key arrives"
        close_window
    fi
    from_proxmox "${ticket%3}4"
    LOG=$W/stale.log
    setsid timeout 30 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file --debug=spice < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    gone 1 "a ticket the proxy refuses"
    log_says "and says why" "didn't connect to machine 100 on pve: 401 invalid ticket. A file from Proxmox works for about half a minute" 1
    stop_machine
    from_proxmox "$ticket"
    with_tls two disable-ticketing=on || { kill "$PROXY_PID"; return; }
    on_terminal other --answer "Connect anyway" n
    gone 1 "no to a certificate of the authority's for another subject"
    log_says "which is said" "it is for CN=other.test, not for OU=PVE Cluster Node" 1
    kill "$PROXY_PID"
}
# heard WHAT WANT HZ [ARGS...]: what reaches the run's own sink in the next second and a half
# (tests/smoke/tone.py's WANT).
heard() {
    local out what=$1
    timeout -s INT 2 pw-record --target smoke-sink -P '{ stream.capture.sink=true }' --rate 48000 --channels 2 --format s16 "$W/heard.wav" >> "$W/record.log" 2>&1
    out=$(python3 "$ROOT/tests/smoke/tone.py" "$W/heard.wav" --want "$2" --hz "$3" --skip-ms 500 --level 300 "${@:4}" 2>&1) && pass "$what ($out)" || fail "$what ($out)"
    LEVEL=$(sed -n 's/.*level \(-*[0-9]*\).*/\1/p' <<< "$out")
}
case_sound() {
    local tool full at size
    for tool in pipewire wireplumber pipewire-pulse pw-record pw-play; do
        command -v "$tool" > /dev/null || { echo "SKIP: sound ($tool is missing)"; return; }
    done
    [ "${PULSE_SINK:-}" = smoke-sink ] && [ -S "$XDG_RUNTIME_DIR/pipewire-0" ] || { fail "no PipeWire of the run's own"; return; }
    [[ "$(qemu-system-x86_64 -audiodev help 2>&1)" == *spice* ]] || { echo "SKIP: sound (this QEMU has none for SPICE)"; return; }
    SERIAL=$W/serial
    # What it hears is what the sink plays.
    export PULSE_SOURCE=smoke-sink.monitor
    sound_machine() {
        rm -f "$SERIAL"
        bare -machine pc,accel=kvm:tcg -drive "format=raw,file=$W/ses-sound.img,if=floppy" -serial "file:$SERIAL" -audiodev spice,id=card -device AC97,audiodev=card -spice "$1"
        until_line "$SERIAL" "^ready" 20 || { fail "the guest didn't come up"; tail -3 "$TRACE"; return 1; }
    }
    sector ses-sound && sound_machine "$OPEN" && session || return
    heard "nothing is heard of a machine that plays nothing" none 1000
    kb +2 -2
    log_says "it plays" "sound: the machine plays, at 48000 Hz, 2 channel" 5
    log_says "through the session's player" "^audio: 48000 Hz, 2 channel\(s\), buffer up to 150 ms, through" 5
    sleep 1
    heard "its tone is heard, steady" steady 1000
    full=$LEVEL
    kb +3 -3
    log_says "its volume is turned down" "sound: the machine's volume, of 65535: [0-9]{4} left" 5
    sleep 0.5
    heard "the tone goes on" steady 1000
    [ -n "$LEVEL" ] && [ "$LEVEL" -le $(( full - 15 )) ] && [ "$LEVEL" -ge $(( full - 22 )) ] && pass "and is quieter ($full, now $LEVEL dBFS)" || fail "its level: $full, now $LEVEL dBFS"
    kb +2 -2
    log_says "it stops" "sound: the machine has stopped playing" 5
    sleep 0.5
    heard "nothing is heard any more" none 1000
    kb +4 -4
    sleep 1
    grep -aqE "machine records|the microphone is on" "$LOG" && fail "the microphone was opened, which the file doesn't ask for" || pass "it records, and gets no microphone, which the file doesn't ask for"
    kb +4 -4
    close_window
    # The microphone.
    echo "audiocapturemode:i:1" >> "$W/vm.rustytsc"
    session || return
    python3 - "$W/tone.wav" <<'PY'
import math, struct, sys, wave
w = wave.open(sys.argv[1], "wb"); w.setparams((2, 2, 48000, 0, "NONE", ""))
w.writeframes(b"".join(struct.pack("<hh", *[int(8000 * math.sin(2 * math.pi * 440 * n / 48000))] * 2) for n in range(48000 * 12)))
PY
    pw-play --target smoke-sink "$W/tone.wav" & GUEST_PIDS="${GUEST_PIDS:-} $!"
    sleep 1
    grep -aq "the microphone is on" "$LOG" && fail "the microphone is on, and nothing records" || pass "the microphone is off until the machine records"
    kb +4 -4
    log_says "the machine records" "sound: the machine records, at 48000 Hz, 2 channel" 5
    log_says "the microphone is on" "audio: the microphone is on" 5
    sleep 1
    at=$(stat -c %s "$SERIAL")
    sleep 2
    size=$(stat -c %s "$SERIAL")
    kb +4 -4
    log_says "it stops recording" "sound: the machine has stopped recording" 5
    log_says "and the microphone is off" "audio: the microphone is off" 5
    python3 - "$SERIAL" "$at" "$size" "$W/recorded.wav" <<'PY'
import struct, sys, wave
data = open(sys.argv[1], "rb").read()[int(sys.argv[2]):int(sys.argv[3])]
w = wave.open(sys.argv[4], "wb"); w.setparams((1, 2, 6000, 0, "NONE", ""))
w.writeframes(b"".join(struct.pack("<h", (b - 256 if b > 127 else b) * 256) for b in data))
PY
    out=$(python3 "$ROOT/tests/smoke/tone.py" "$W/recorded.wav" --want steady --hz 440 2>&1) && pass "what it heard arrived in the machine, steady ($out)" || fail "in the machine ($out)"
    close_window
    # Not to be played: its sound isn't asked for.
    echo "audiomode:i:2" >> "$W/vm.rustytsc"
    session || return
    kb +2 -2
    sleep 1
    grep -aqE "machine plays|^audio: 48000" "$LOG" && fail "\"Do not play\" plays" || pass "with \"Do not play\" nothing is asked for"
    kb +2 -2
    close_window
    stop_machine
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
# relay WORD: tell the relay, and wait until it is done.
relay() { local m; m=$(mark "$W/relay.log"); echo "$1" >&8; until_line "$W/relay.log" "^$1" 5 "$m" || fail "the relay didn't $1"; }
attempts() { since "$LOG" "${1:-0}" | grep -ac "^reconnecting: attempt"; }
case_back() {
    local rp=$(( PORT + 100 )) m n notice pix="python3 $ROOT/tests/smoke/pix.py"
    [ -n "${OWN_NETWORK:-}" ] && { ip link set lo up || { fail "no network of its own"; return; }; }
    identity one || return
    # (A password of this test's own.)
    with_tls one password-secret=ticket -object secret,id=ticket,data=smoke-right || return
    mkfifo "$W/relay-in"
    python3 "$ROOT/tests/smoke/ses-relay.py" "$rp" "$PORT" < "$W/relay-in" > "$W/relay.log" 2>&1 &
    RELAY_PID=$!
    exec 8> "$W/relay-in"
    until_line "$W/relay.log" "^listening" 5 || { fail "no relay"; return; }
    printf 'full address:s:spice://127.0.0.1:%s\nscreen mode id:i:1\n' "$rp" > "$W/vm.rustytsc"
    # The certificate is accepted for this once, and the password typed and not saved.
    PTY_SECS=80 on_terminal broken --answer "Connect anyway" y --answer "Password:" smoke-right --answer "Remember" n
    window || return
    notice="$(( WX + WW / 2 - 200 )) $(( WY + WH / 2 - 20 )) $(( WX + WW / 2 - 60 )) $(( WY + WH / 2 + 20 ))"
    G=$(mark "$SERIAL")
    kb +30 -30
    until_bytes k "1e 9e" "a key arrives before"
    relay break
    log_says "a connection that breaks is said to, and another tried" "^reconnecting: attempt 1 of 20" 3
    log_says "with the reason" "^spice: the connection to 127.0.0.1:$rp broke" 1
    G=$(mark "$SERIAL")
    kb +30 -30
    log_says "then another, the server not being there" "^reconnecting: attempt 2 of 20" 3
    log_says "for that reason" "^spice: can't connect to 127.0.0.1:$rp" 1
    grim -t ppm "$W/notice.ppm"
    $pix "$W/notice.ppm" far $notice 0 0 0 12 1500 > /dev/null && pass "the window says that it is reconnecting" || fail "no notice in the window ($notice): notice.ppm"
    relay back
    log_says "the session is back once the server is" "^reconnected" 8
    log_says "with the machine's screen" "spice: back: a desktop of 720x400" 1
    [ "$(grep -aciE "^tty: .*(connect anyway|password)" "$LOG")" = "$(sed '/^reconnecting: attempt 1/,$d' "$LOG" | grep -aciE "^tty: .*(connect anyway|password)")" ] \
        && until_line "$LOG" "keyring: signing in again to .* with the password held for this session" 1 && pass "signed in again with nobody asked" || { fail "the second sign-in"; since "$LOG" 0 | grep -aE "^tty: |keyring" | tail -5; }
    sleep 1
    kb +48 -48
    until_bytes k "30 b0" "keys arrive again, without what was typed meanwhile"
    grim -t ppm "$W/back.ppm"
    $pix "$W/back.ppm" near $notice 0 0 0 6 0.99 > /dev/null && pass "the notice is gone, and the picture there" || fail "the picture after coming back: back.ppm"
    if [ -n "${OWN_NETWORK:-}" ]; then
        m=$(mark "$LOG")
        ip link set lo down
        log_says "a network on which nothing comes is noticed" "^reconnecting: attempt 1 of 20" 15 "$m"
        sleep 1
        ip link set lo up
        log_says "and the session is back when the network is" "^reconnected" 8 "$m"
        sleep 1
        G=$(mark "$SERIAL")
        kb +48 -48
        until_bytes k "30 b0" "with its keyboard"
    else
        echo "SKIP: a network on which nothing comes any more: this kernel gives a user none of their own"
    fi
    m=$(mark "$LOG")
    relay cut
    log_says "a connection that was closed is the server's end" "ended: Server" 5 "$m"
    [ "$(attempts "$m")" = 0 ] && pass "and isn't made again" || fail "it was made again"
    gone 0 "the server closed the connection"
    grep -aq smoke-right <(grep -av "^tty: " "$W"/*.log) && fail "the password is in a log" || pass "the password is in no log of ours"
    # As the file says.
    stop_machine
    machine -spice "$OPEN" || return
    # Another viewer takes the machine, with the pointer moving: it isn't taken back.
    printf 'full address:s:spice://127.0.0.1:%s\nscreen mode id:i:1\n' "$PORT" > "$W/vm.rustytsc"
    session || return
    local first=$SPID
    LOG=$W/second.log
    setsid timeout 40 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file --debug=spice < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    until_line "$LOG" "signed in to the remote computer" 20 && pass "another viewer takes the machine" || { fail "the second viewer"; tail -4 "$LOG"; }
    sleep 4
    kill -0 "$first" 2> /dev/null && { fail "the first session goes on"; kill "$first"; } || pass "the first session ends"
    [ "$(grep -ac "^reconnecting" "$W/session.log")" = 0 ] && kill -0 "$SPID" 2> /dev/null && pass "and doesn't take it back" || { fail "it was taken back"; grep -a "^spice\|^reconn\|ended" "$W/session.log" "$LOG" | tail -6; }
    close_window
    for n in 0 2; do
        relay back
        printf 'full address:s:spice://127.0.0.1:%s\nscreen mode id:i:1\nautoreconnection enabled:i:%s\nautoreconnect max retries:i:2\n' "$rp" "$(( n > 0 ))" > "$W/vm.rustytsc"
        session || return
        relay break
        gone 1 "the connection broke, with $n attempts allowed"
        [ "$(attempts)" = "$n" ] && pass "after $n attempts" || fail "$(attempts) attempts, not $n"
    done
    kill "$RELAY_PID"; RELAY_PID=
}
near() { python3 "$ROOT/tests/smoke/pix.py" "$W/$2.ppm" near $3 $4 6 0.99 > /dev/null && pass "$1" || fail "$1: not so in $2.ppm at $3"; }
case_displays() {
    local tool red="208 48 32" green="32 160 64"
    for tool in spice-vdagentd spice-vdagent Xvnc xrandr; do
        command -v "$tool" > /dev/null || [ -x "/usr/sbin/$tool" ] || { echo "SKIP: a machine with two displays ($tool is missing)"; return; }
    done
    source "$ROOT/tests/smoke/outputs.sh"
    sector ses-displays || return
    bare -machine pc,accel=kvm:tcg -device secondary-vga -drive "format=raw,file=$W/ses-displays.img,if=floppy" -chardev "socket,id=one,path=$W/port,server=on,wait=off" -device isa-serial,chardev=one \
        -chardev spicevmc,id=two,name=vdagent -device isa-serial,chardev=two -spice "$OPEN"
    x_server || return
    sleep 1
    # In one window.
    session || return
    log_says "a machine with two displays is one desktop" "spice: the machine's displays: 800x500 at 0,0; 1024x600 at 800,0" 3
    # (The window grows with it.)
    sleep 0.7; box
    DW=1824 DH=600
    grim -t ppm "$W/window.ppm"
    near "the first at the left" window "$(at 20 20) $(at 780 480)" "$red"
    near "the second beside it" window "$(at 820 20) $(at 1800 580)" "$green"
    near "and nothing below the lower one" window "$(at 20 520) $(at 780 590)" "0 0 0"
    close_window
    # On two monitors.
    smoke_outputs MAIN:1600x1000@0,0 OUT2:1280x800@1600,0 || { fail "no second monitor"; return; }
    printf 'full address:s:spice://127.0.0.1:%s\nscreen mode id:i:2\nuse multimon:i:1\ndisplayconnectionbar:i:0\n' "$PORT" > "$W/vm.rustytsc"
    session || return
    log_says "on two monitors, each display is on one" "monitors: .*each of its screens is on one of 2 monitor.s. here: 800x500 at 0,0; 1024x600 at 800,0" 4
    grep -aq "monitors: asking" "$LOG" && fail "a machine without an agent was asked for a layout" || pass "and nothing is asked of a machine without an agent"
    wait_wins 2 "\|1\|" 5 "$APP_ID" && pass "full screen" || fail "the windows: $(wins_out "$APP_ID" | tr '\n' ' ')"
    sleep 1
    smoke_shot one HEADLESS-1 1
    smoke_shot two "$OUT2" 1
    near "the first shows the first display" one "10 10 1590 990" "$red"
    near "the second the second" two "10 10 1270 790" "$green"
    two_outputs || { fail "the X server took no second output"; return; }
    agent_up || return
    log_says "with its agent, the machine is asked for our layout" "monitors: asking the server for 2 monitor.s., 2880x1000 in all" 8
    comes "which its agent sets there" "1280x800+1600+0 1600x1000+0+0" two_there
    log_says "displays that don't follow stay as they are" "monitors: the server didn't take our layout; its desktop stays as it is" 5
    wait_wins 2 "\|1\|" 5 "$APP_ID" && pass "each on its monitor still" || fail "the windows now: $(wins_out "$APP_ID" | tr '\n' ' ')"
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 2240 400 272 1
    until_line "$W/vdagentd.log" "mouse-event: mon 1 512x300" 3 && pass "a click in the middle of the second monitor is in the middle of the second display" \
        || { fail "where the agent has the pointer:"; grep "mouse-event" "$W/vdagentd.log" | tail -2; }
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" 800 500 272 1
    until_line "$W/vdagentd.log" "mouse-event: mon 0 400x250" 3 && pass "and one on the first on the first" \
        || { fail "where the agent has the pointer:"; grep "mouse-event" "$W/vdagentd.log" | tail -2; }
    M=$(mark "$LOG")
    smoke_unplug OUT2
    log_says "with one monitor left, the machine is asked for one display" "monitors changed: 1 monitor|asking the server for 1 monitor" 5
    log_says "the other isn't shown any longer" "spice: the machine's displays: 800x500 at 0,0$" 3 "$M"
    wait_wins 1 "^HEADLESS-1\\|" 5 "$APP_ID" && pass "in one window" || fail "the windows then: $(wins_out "$APP_ID" | tr '\n' ' ')"
    comes "and the machine has one" "1600x1000+0+0" two_there
    M=$(mark "$LOG")
    smoke_outputs MAIN:1600x1000@0,0 OUT2:1280x800@1600,0 || fail "the second monitor didn't come back"
    log_says "with the monitor back, both displays are" "spice: the machine's displays: 800x500 at 0,0; 1024x600 at 800,0" 5 "$M"
    wait_wins 2 "\\|1\\|" 8 "$APP_ID" && pass "on two monitors" || fail "the windows then: $(wins_out "$APP_ID" | tr '\n' ' ')"
    close_window
    # The connection breaks right after it was asked for the layout, and is back after that
    # one's time is over: the machine has as long again.
    mkfifo "$W/relay-in"
    python3 "$ROOT/tests/smoke/ses-relay.py" $(( PORT + 100 )) "$PORT" < "$W/relay-in" > "$W/relay.log" 2>&1 &
    RELAY_PID=$!
    exec 8> "$W/relay-in"
    until_line "$W/relay.log" "^listening" 5 || { fail "no relay"; return; }
    sed -i "s|:$PORT\$|:$(( PORT + 100 ))|" "$W/vm.rustytsc"
    LOG=$W/session.log
    setsid timeout 80 "$BIN/rustytsc-session" "$W/vm.rustytsc" --trust-file --debug=spice < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    until_line "$LOG" "monitors: asking the server for 2 monitor" 20 && echo break >&8 || fail "no layout was asked for: $(tail -2 "$LOG")"
    until_line "$LOG" "attempt 2 of" 10; echo back >&8
    log_says "a break while the layout is on its way" "^reconnected" 15
    sleep 1.2
    grep -aq "the displays aren't as asked" "$LOG" && fail "the layout was given up before the machine could take it" || pass "the machine has its time again for the layout"
    log_says "and then it is told as before" "the displays aren't as asked" 5
    close_window
    kill "$RELAY_PID"; RELAY_PID=
    # In one window again, the machine having an agent now.
    smoke_unplug OUT2
    printf 'full address:s:spice://127.0.0.1:%s\n' "$PORT" > "$W/vm.rustytsc"
    session || return
    log_says "a session in one window shows the first display alone, as the agent can switch the other off" "the connection can: take a new size, take several monitors" 5
    grep -aq "displays: 800x500 at 0,0; " "$LOG" && fail "both were shown" || pass "from its first picture on"
    close_window
}
# two_outputs: the X server gets a second one, as from a VNC viewer that asks for it.
two_outputs() {
    timeout 5 python3 -I - $(( PORT + 300 )) <<'PY'
import socket, struct, sys, time
s = socket.create_connection(("127.0.0.1", int(sys.argv[1])))
def get(n):
    d = b""
    while len(d) < n:
        d += s.recv(n - len(d)) or sys.exit("closed")
    return d
get(12); s.sendall(b"RFB 003.008\n"); get(get(1)[0]); s.sendall(b"\1"); get(4)
s.sendall(b"\1"); get(struct.unpack(">20xI", get(24))[0])
s.sendall(struct.pack(">BxHi", 2, 1, -308))
s.sendall(struct.pack(">BBHHHH", 3, 0, 0, 0, 1, 1)); time.sleep(0.5)
s.sendall(struct.pack(">BxHHBx", 251, 1824, 600, 2) + struct.pack(">IHHHHI", 1, 0, 0, 800, 500, 0) + struct.pack(">IHHHHI", 2, 800, 0, 1024, 600, 0)); time.sleep(0.5)
PY
    [ "$(two_there | wc -w)" = 2 ]
}
two_there() { on_x xrandr 2> /dev/null | grep ' connected' | grep -oE '[0-9]+x[0-9]+\+[0-9]+\+[0-9]+' | sort | tr '\n' ' ' | sed 's/ $//'; }
"case_$CASE"
stop_machine
echo "spice-smoke: done"
exit "$FAILED"
