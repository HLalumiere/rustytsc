#!/usr/bin/env bash
# A session on a real QEMU's VNC console: keys, sizes, the mouse and sound of a machine with
# one screen, and the screens of one machine as one session ("vnc heads"). No remote
# computer.
#
# The machine with one screen is booted from one sector (tests/smoke/ses-boot.S), which
# writes every byte of its keyboard and its PS/2 mouse on the serial line, and on four keys
# changes its screen's size and its speaker: it needs QEMU, gcc and nothing else. What it
# checks stands in for these live cases (tests/live/cases.toml), in part:
#   V22  keys go by scancode: the key pressed reaches the machine as that key, on a German
#        keyboard here too, and those of the extended set (right Ctrl, an arrow); the
#        machine's screen going from 720x400 to 1024x768 and back, the session's desktop
#        follows, and the window shows all of it, from edge to edge;
#   V29  no tablet: the log says that the mouse takes how far the pointer moved; the
#        machine's mouse moves as ours does, and with the pointer locked (Ctrl+Alt+M) as
#        far as ours, past the window's edge, until Ctrl+Alt+M again;
#   V31  the machine's sound: asked for at 48000 Hz in stereo, and what reaches the sound
#        server here (the run's own PipeWire) is the machine's 440 Hz, steady: a sample's
#        bytes the wrong way round, or a wrong rate, isn't. Silent before and after.
#
# For the rest: where QEMU sends what each screen's connection gives it, and that the
# session's two ways to send the pointer reach the device they are meant for.
#
# That machine has two screens (virtio-vga with two outputs) and a VNC display for each
# (-vnc ...,head=N, ports 5970 and 5971, no password, this machine only). Its system is
# one small program (tests/qemu/init.c, the init of an initramfs under Ubuntu's kernel):
# it loads the input drivers and writes on the serial line every event of every input
# device. QEMU's own trace says which screen's console each event was for. Neither
# screen shows a desktop: the first has the firmware's text (720x400), the second
# QEMU's "not active" picture (640x480).
#
# What it checks with that one:
#   - the probe (crates/rfb's "probe" example, a click and a key on each screen):
#     QEMU hands each to the console of the screen it came from; the pointer's place
#     goes as a part of that screen's own picture; with one tablet both screens' reach
#     that tablet, with a tablet bound to each screen (display=,head=) each reaches its
#     own, with none the PS/2 mouse's absolute extension takes both; keys reach the one
#     keyboard from either screen;
#   - the session (rustytsc-session in a headless sway, both ports as one desktop of
#     1360x480): with nothing said the pointer over the second screen reaches the one
#     tablet as its place in the whole desktop, through the first screen's connection;
#     with "vnc heads tablets" and a tablet for each screen it reaches the second
#     screen's tablet, as its place on that screen; a key reaches the keyboard.
#
# Usage: scripts/qemu-heads.sh [--fetch]
#   --fetch   first download what is missing as Ubuntu's packages (apt-get download:
#             QEMU, its firmware, a kernel and its modules, about 70 MB) and unpack
#             them under ~/.cache/rustytsc/qemu (RT_QEMU_DIR). Nothing is installed and
#             no root is needed.
#   Build first: scripts/cargo.sh build -p rustytsc-session -p rfb --bins --examples.
#   Logs in /tmp/rt-qemu-heads (SMOKE_DIR). Needs gcc with a static C library, cpio and
#   gzip; the machine with one screen needs only QEMU (its package brings the firmware) and
#   gcc, so an installed QEMU does for it without --fetch, and the rest is skipped where no
#   kernel is found (Ubuntu's own in /boot is root's to read). Not one of
#   scripts/smoke.sh's: CI's runners have no QEMU. Without QEMU and without --fetch it says
#   so and checks nothing (exit 0). CASES="console" or "heads" runs only that part.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
Q=${RT_QEMU_DIR:-$HOME/.cache/rustytsc/qemu}
LIBS=$Q/root/usr/lib/x86_64-linux-gnu

# --- QEMU, a kernel and its modules ------------------------------------------------------
if [ "${1:-}" = --fetch ] && [ -z "${RT_HEADLESS_DIR:-}" ]; then
    mkdir -p "$Q/debs" "$Q/root" "$Q/guest" || exit 2
    V=$(apt-cache depends linux-image-virtual | sed -n 's/.*Depends: linux-image-\(.*\)/\1/p' | head -1)
    [ -n "$V" ] || { echo "no kernel package found (apt-cache depends linux-image-virtual)"; exit 2; }
    ( cd "$Q/debs" && apt-get download qemu-system-x86 qemu-system-common qemu-system-data seabios libfdt1 libslirp0 zstd "linux-image-$V" "linux-modules-$V" ) || exit 2
    for d in "$Q"/debs/qemu-system-*.deb "$Q"/debs/seabios_*.deb "$Q"/debs/libfdt1_*.deb "$Q"/debs/libslirp0_*.deb; do dpkg -x "$d" "$Q/root" || exit 2; done
    for d in "$Q"/debs/linux-image-*.deb "$Q"/debs/linux-modules-*.deb "$Q"/debs/zstd_*.deb; do dpkg -x "$d" "$Q/guest" || exit 2; done
fi
if [ -x "$Q/root/usr/bin/qemu-system-x86_64" ]; then
    export LD_LIBRARY_PATH=$LIBS${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH} QEMU_MODULE_DIR=$LIBS/qemu
    QEMU=("$Q/root/usr/bin/qemu-system-x86_64" -L "$Q/root/usr/share/qemu" -L "$Q/root/usr/share/seabios")
elif command -v qemu-system-x86_64 > /dev/null; then
    QEMU=(qemu-system-x86_64)
else
    echo "SKIP: no QEMU on this machine (nor under $Q: --fetch gets one): nothing checked"
    exit 0
fi
KERNEL=$(ls "$Q"/guest/boot/vmlinuz-* 2> /dev/null | sort -V | tail -1)
want() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }
V=${KERNEL:-}
V=${V##*/vmlinuz-}
MODULES=$Q/guest/lib/modules/$V/kernel
ZSTD=$(command -v zstd || echo "$Q/guest/usr/bin/zstd")
if missing=$(ldd "${QEMU[0]}" 2> /dev/null | grep "not found"); then echo "QEMU lacks libraries:"; echo "$missing"; exit 2; fi

if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0"
fi
BIN=${CARGO_TARGET_DIR:-$HOME/.cache/rustytsc/target}/debug
W=${SMOKE_DIR:-/tmp/rt-qemu-heads}
FAILED=0
APP_ID=io.github.hlalumiere.rustytsc
source "$ROOT/tests/smoke/headless-sway.sh"
source "$ROOT/tests/smoke/input.sh"
PORT_A=5970
PORT_B=5971

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
[ -x "$BIN/rustytsc-session" ] && [ -x "$BIN/examples/probe" ] || { echo "the session or the probe is missing: scripts/cargo.sh build -p rustytsc-session -p rfb --bins --examples"; exit 2; }
for tool in gcc ld swaymsg python3 grim; do command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }; done

stop_machine() { [ -n "${QEMU_PID:-}" ] && kill "$QEMU_PID" 2> /dev/null && wait "$QEMU_PID" 2> /dev/null; QEMU_PID=; }
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    kb_stop
    drop_pointer
    smoke_kill TERM "^(timeout -s INT [0-9]+ )?pw-record "
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "^$BIN/rustytsc-session "
    stop_machine
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the session, QEMU and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }

mark() { wc -l < "$1" 2> /dev/null || echo 0; }
# (The serial line's lines end in a carriage return.)
since() { tail -n +"$(( $2 + 1 ))" "$1" | tr -d '\r'; }
# device NAME: the number the guest gave the NAMEth (1, 2) "QEMU USB Tablet", or the
# device whose name holds NAME.
device() { grep -a "^device [0-9]*: .*$1" "$SERIAL" | grep -av ": x from" | sed -n "${2:-1}s/^device \([0-9]*\):.*/\1/p"; }
# seen WHAT FILE MARK ERE: a line of the file since the mark matches.
seen() {
    if since "$2" "$3" | grep -aqE -- "$4"; then pass "$1"; else fail "$1: no line like '$4'"; since "$2" "$3" | grep -a "abs\|btn\|^event" | sort | uniq -c | head -8; fi
}
unseen() {
    if since "$2" "$3" | grep -aqE -- "$4"; then fail "$1: $(since "$2" "$3" | grep -aE -- "$4" | head -2 | tr '\n' ' ')"; else pass "$1"; fi
}
smoke_build_helpers && smoke_start_sway < /dev/null || { stop; exit 2; }
smoke_watchdog 280
kb_start || { echo "vk didn't start"; stop; exit 2; }
keep_pointer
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
# session NAME LINE...: a session on the machine (the port, and these lines), signed in, its
# window there. Sets SPID, LOG and the window's box WX WY WW WH. heads_session: the same on
# its two screens as one desktop.
heads_session() { local name=$1; shift; session "$name" "vnc heads:s:$PORT_B" "$@"; }
session() {
    local name=$1 i
    shift
    LOG=$W/$name.log
    { printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\nvnc allow none:i:1\n' "$PORT_A"; printf '%s\n' "$@"; } > "$W/$name.rustytsc"
    setsid timeout 120 "$BIN/rustytsc-session" "$W/$name.rustytsc" --trust-file --debug=vnc < /dev/null > "$LOG" 2>&1 &
    SPID=$!
    for i in $(seq 150); do grep -aq "signed in to the remote computer\|^Connection failed\|panicked" "$LOG" && break; sleep 0.2; done
    grep -aq "signed in to the remote computer" "$LOG" || { fail "$name: no sign-in"; tail -5 "$LOG"; return 1; }
    for i in $(seq 50); do read -r WX WY WW WH <<< "$(swaymsg -t get_tree | python3 "$W/wins.py" "$APP_ID" | head -1)"; [ -n "${WH:-}" ] && break; sleep 0.2; done
    [ -n "${WH:-}" ] || { fail "$name: no window"; return 1; }
    sleep 1.5
    box
}
box() { read -r WX WY WW WH <<< "$(swaymsg -t get_tree | python3 "$W/wins.py" "$APP_ID" | head -1)"; }
end_session() {
    local i
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
    for i in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
    kill -0 "$SPID" 2> /dev/null && { fail "$(basename "$LOG" .log): still running 10 s after closing the window"; kill "$SPID" 2> /dev/null; }
    wait "$SPID" 2> /dev/null
}
# at X Y: the output's pixel for the desktop's pixel (DW DH its size), in the window as it is.
DW=1360 DH=480
at() { echo "$(( WX + $1 * WW / DW )) $(( WY + $2 * WH / DH ))"; }

# --- A machine with one screen: keys, sizes, a relative mouse, sound ----------------------
# lines: what the guest wrote since G. bytes KIND: its bytes of that kind (k, m) since G.
lines() { since "$SERIAL" "$G"; }
bytes() { lines | awk -v k="$1" '$1 == k { printf "%s%s", s, $2; s = " " }'; }
# until_bytes KIND WANT WHAT: the guest gets those bytes since G, within 3 s.
until_bytes() {
    local i got=
    for i in $(seq 15); do got=$(bytes "$1"); [ "$got" = "$2" ] && break; sleep 0.2; done
    [ "$got" = "$2" ] && pass "$3 ($got)" || fail "$3: the machine's keyboard gave '$got', not '$2'"
}
# moved: how far the guest's mouse went since G, "ACROSS DOWN" (its reports: three bytes,
# the signs in the first, up counted as more).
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
# log_wait ERE SECS [MARK]: the session's log has such a line (after MARK).
log_wait() {
    local i
    for i in $(seq $(( $2 * 5 ))); do since "$LOG" "${3:-0}" | grep -aqE -- "$1" && return 0; sleep 0.2; done
    return 1
}
# tone WHAT WANT: two seconds of what reaches the run's own sound server (smoke-sink):
# tone.py's verdict (steady, none).
tone() {
    local out
    timeout -s INT 3 pw-record --target smoke-sink -P '{ stream.capture.sink=true }' --rate 48000 --channels 2 --format s16 "$W/$2.wav" >> "$W/record.log" 2>&1
    if out=$(python3 "$ROOT/tests/smoke/tone.py" "$W/$2.wav" --want "$2" --skip-ms 500 2>&1); then pass "$1 ($out)"; else fail "$1 ($out)"; fi
}
console() {
    local i before top bottom y0 y1
    TRACE=$W/console.trace SERIAL=$W/console.serial
    gcc -c -m32 "$ROOT/tests/smoke/ses-boot.S" -o "$W/boot.o" && ld -m elf_i386 -Ttext 0x7c00 --oformat binary "$W/boot.o" -o "$W/boot.img" \
        || { fail "the guest of one sector didn't build"; return 1; }
    timeout 200 "${QEMU[@]}" -nodefaults -machine pc,accel=kvm:tcg,pcspk-audiodev=sound -audiodev none,id=sound -m 32 -vga std -display none \
        -drive "format=raw,file=$W/boot.img,if=floppy" -monitor none -serial "file:$SERIAL" -vnc "127.0.0.1:$(( PORT_A - 5900 )),audiodev=sound" > "$W/console.qemu" 2>&1 &
    QEMU_PID=$!
    for i in $(seq 100); do grep -aq "^ready" "$SERIAL" 2> /dev/null && break; sleep 0.2; done
    grep -aq "^ready" "$SERIAL" 2> /dev/null || { fail "console: the guest didn't come up"; tail -3 "$W/console.qemu"; return 1; }
    swaymsg "for_window [app_id=\"$APP_ID\"] floating enable" > /dev/null
    session console || return 1
    grep -aq "a desktop of 720x400" "$LOG" && [ "$WW $WH" = "720 400" ] && pass "V22: the machine's text screen, 720x400, and a window of its size" \
        || fail "V22: a window of ${WW}x$WH; $(grep -a -m1 'a desktop of' "$LOG")"
    local DW=720 DH=400
    # Keys.
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(at 360 200) 272 0
    sleep 0.5
    G=$(mark "$SERIAL")
    kb +30 -30 +42 +31 -31 -42 +97 -97 +103 -103 +86 -86
    until_bytes k "1e 9e 2a 1f 9f aa e0 1d e0 9d e0 48 e0 c8 56 d6" "V22: each key arrives as the key it is, right Ctrl, an arrow and the 102nd key too"
    G=$(mark "$SERIAL")
    # A German keyboard's "z" is where the machine's own layout says what it is.
    timeout 20 env VK_SYMBOLS='pc+de+inet(evdev)' "$W/vk" m0 s300 +21 -21 s200
    until_bytes k "15 95" "V22: and by the key pressed, not by what it types here (a German z)"
    # Sizes: the guest's "1" (green rows at the top, red ones at the bottom) and "2".
    kb +2 -2
    log_wait "vnc: the desktop is now 1024x768" 5 && pass "V22: the machine's screen becomes 1024x768, and the session's desktop with it" || fail "V22: no desktop of 1024x768"
    # All of it shows in the window as it is: the green rows along its top, the red ones
    # along its bottom, from edge to edge.
    # rows_at COLOUR: their box in the picture, "X0 Y0 X1 Y1".
    rows_at() { python3 "$ROOT/tests/smoke/pix.py" "$W/large.ppm" find 0 0 "$SWAY_W" "$SWAY_H" $1 60; }
    for i in $(seq 15); do
        sleep 0.3
        grim -t ppm "$W/large.ppm"
        box
        top=$(rows_at "0 255 0") bottom=$(rows_at "255 0 0")
        read -r _ _ _ y1 <<< "$top"
        read -r _ y0 _ _ <<< "$bottom"
        [[ "$top" == "$WX $WY $(( WX + WW - 1 )) "* && "$bottom" == "$WX "*" $(( WX + WW - 1 )) $(( WY + WH - 1 ))" ]] && break
    done
    # (32 rows of 768, a row more or less.)
    [[ "$top" == "$WX $WY $(( WX + WW - 1 )) "* && "$bottom" == "$WX "*" $(( WX + WW - 1 )) $(( WY + WH - 1 ))" ]] \
        && [ $(( (y1 + 1 - WY) * 768 / WH )) -ge 28 ] && [ $(( (y1 + 1 - WY) * 768 / WH )) -le 36 ] && [ $(( (WY + WH - y0) * 768 / WH )) -ge 28 ] && [ $(( (WY + WH - y0) * 768 / WH )) -le 36 ] \
        && pass "V22: all of it shows, from edge to edge of the ${WW}x$WH window" || fail "V22: 1024x768 in the window at $WX,$WY ${WW}x$WH: its top rows at '$top', its bottom ones at '$bottom'"
    before=$(mark "$LOG")
    kb +3 -3
    log_wait "vnc: the desktop is now 720x400" 5 "$before" && pass "V22: and 720x400 again" || fail "V22: no desktop of 720x400 again"
    # The mouse: no tablet, so it takes how far the pointer moved.
    log_wait "^vnc: the remote computer's mouse takes how far the pointer moved, not where it is: Ctrl\+Alt\+M locks" 3 \
        && pass "V29: the log says that the mouse takes how far the pointer moved" || fail "V29: no word in the log on the relative mouse"
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(at 360 200) 272 0
    sleep 0.5
    G=$(mark "$SERIAL")
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" "@$(at 360 200 | tr ' ' ,)" "~$(at 460 140 | tr ' ' ,),10,20" s200
    sleep 0.5
    [ "$(moved)" = "100 -60" ] && pass "V29: the machine's mouse moves as ours does (100 across, 60 up)" || fail "V29: ours went 100 across and 60 up, the machine's $(moved)"
    before=$(mark "$LOG")
    kb +29 +56 m12 +50 -50 m0 -56 -29
    log_wait "^relative mouse: locked, its motion goes as deltas" 5 "$before" && pass "V29: Ctrl+Alt+M locks the pointer" || fail "V29: not locked: $(since "$LOG" "$before" | grep -a "relative mouse" | tail -2 | tr '\n' ';')"
    G=$(mark "$SERIAL")
    # Further than the window is wide.
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" $(for i in $(seq 30); do echo ">40,-20 s15"; done) c272 s200
    sleep 0.5
    [ "$(moved)" = "1200 -600" ] && pass "V29: locked, the machine's mouse goes as far as ours, past the window's edge (1200 across, 600 up)" || fail "V29: locked, ours went 1200 across and 600 up, the machine's $(moved)"
    bytes m | tr ' ' '\n' | awk 'NR % 3 == 1 && $1 ~ /[9b]$/ { n++ } END { exit !n }' && pass "V29: and a click arrives" || fail "V29: no button in the machine's reports"
    before=$(mark "$LOG")
    kb +29 +56 m12 +50 -50 m0 -56 -29
    log_wait "^relative mouse off" 5 "$before" && pass "V29: Ctrl+Alt+M again lets it go" || fail "V29: not let go"
    # Sound: the guest's "3" and "4".
    log_wait "^vnc: the server has sound: asked for it, at 48000 Hz in stereo" 2 && pass "V31: the machine's sound is asked for, at 48000 Hz in stereo" || fail "V31: no word in the log on the sound"
    if [ "${PULSE_SINK:-}" = smoke-sink ] && [ -S "${XDG_RUNTIME_DIR:-/nonexistent}/pipewire-0" ] && command -v pw-record > /dev/null; then
        tone "V31: silent before the machine's speaker is on" none
        kb +4 -4
        sleep 1.5
        tone "V31: the machine's 440 Hz play here, steady" steady
        kb +5 -5
        sleep 1.5
        tone "V31: and stop when it does" none
    else
        echo "SKIP: V31: what the sound is here: no PipeWire of the run's own, or no pw-record"
    fi
    grep -aq panicked "$LOG" && fail "console: a panic ($(grep -a -m1 panicked "$LOG"))"
    end_session
}
if want console; then
    console
    stop_machine
    swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
fi

# --- A machine with two screens: what it needs --------------------------------------------
finish() { [ "$FAILED" = 0 ] && echo "qemu-heads: all passed" || echo "qemu-heads: FAILED"; exit "$FAILED"; }
want heads || finish
[ -r "${KERNEL:-}" ] || { echo "SKIP: the machine with two screens: no kernel under $Q/guest/boot (--fetch gets one)"; finish; }
for tool in cpio gzip; do command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }; done
# The guest: our init, and the input drivers in the order they load.
mkdir -p "$W/guest/dev" "$W/guest/m"
: > "$W/guest/modules.list"
for m in hid/hid hid/hid-generic hid/usbhid/usbhid usb/host/xhci-pci-renesas usb/host/xhci-pci virtio/virtio_input input/mouse/psmouse; do
    f=$MODULES/drivers/$m.ko
    if [ -f "$f.zst" ]; then "$ZSTD" -q -d -f "$f.zst" -o "$W/guest/m/${m##*/}.ko"; elif [ -f "$f" ]; then cp "$f" "$W/guest/m/"; else continue; fi
    echo "/m/${m##*/}.ko" >> "$W/guest/modules.list"
done
gcc -static -O1 -o "$W/guest/init" "$ROOT/tests/qemu/init.c" || { echo "the guest's program didn't build (gcc -static)"; exit 2; }
( cd "$W/guest" && find . | cpio -o -H newc 2> /dev/null | gzip -1 > "$W/initramfs.gz" ) || exit 2

# machine NAME DEVICE...: the two-screen machine with those input devices; its trace in
# $W/NAME.trace, the guest's lines in $W/NAME.serial. Sets QEMU_PID, TRACE, SERIAL.
machine() {
    local name=$1 i
    shift
    TRACE=$W/$name.trace SERIAL=$W/$name.serial
    timeout 300 "${QEMU[@]}" -nodefaults -machine pc,accel=kvm:tcg -m 512 -display none \
        -device virtio-vga,max_outputs=2,id=video0 -device qemu-xhci,id=xhci "$@" \
        -kernel "$KERNEL" -initrd "$W/initramfs.gz" -append "console=ttyS0 quiet" \
        -vnc "127.0.0.1:$(( PORT_A - 5900 )),display=video0,head=0,id=first" -vnc "127.0.0.1:$(( PORT_B - 5900 )),display=video0,head=1,id=second" \
        -d trace:input_event_abs,trace:input_event_btn,trace:input_event_rel,trace:input_event_key_qcode -D "$TRACE" \
        -monitor none -serial "file:$SERIAL" > "$W/$name.qemu" 2>&1 &
    QEMU_PID=$!
    for i in $(seq 300); do grep -aq "^ready" "$SERIAL" 2> /dev/null && break; kill -0 "$QEMU_PID" 2> /dev/null || break; sleep 0.2; done
    grep -aq "^ready" "$SERIAL" 2> /dev/null || { fail "$name: the guest didn't come up"; tail -3 "$W/$name.qemu"; return 1; }
}
# probe PORT X,Y: a click there and the key "a", on that screen's connection.
probe() { timeout 20 "$BIN/examples/probe" "127.0.0.1:$1" --allow-none --click "$2" --key 0x61 --frames 2 --quiet 1200 > "$W/probe-$1.log" 2>&1; sleep 0.5; }

# --- The probe: where QEMU sends what a screen's connection gives it ---------------------
# The middle of the first screen (360,200 of 720x400) and a quarter into the second
# (160,120 of 640x480): halves and quarters of the device's 0 to 32767.
if machine one-tablet -device usb-tablet,bus=xhci.0; then
    T=$(device "USB Tablet")
    K=$(device "AT Translated")
    grep -a "^device" "$SERIAL"
    M=$(mark "$TRACE") G=$(mark "$SERIAL")
    probe "$PORT_A" 360,200
    seen "the first screen's pointer is for the first screen's console, as a part of its own picture" "$TRACE" "$M" "input_event_abs con 0, axis x, value 0x3fff"
    seen "its button and its key too" "$TRACE" "$M" "input_event_btn con 0, button left, down 1"
    seen "the one tablet takes it" "$SERIAL" "$G" "^event $T: type 3 code 0 value 1638[0-9]$"
    seen "and the keyboard the key" "$SERIAL" "$G" "^event $K: type 1 code 30 value 1$"
    M=$(mark "$TRACE") G=$(mark "$SERIAL")
    probe "$PORT_B" 160,120
    seen "the second screen's pointer is for the second screen's console, as a part of that picture" "$TRACE" "$M" "input_event_abs con 1, axis x, value 0x1fff"
    unseen "nothing of it is for the first console" "$TRACE" "$M" "input_event_(abs|btn|key_qcode) con 0"
    seen "the same one tablet takes it: the guest can't tell the screens apart" "$SERIAL" "$G" "^event $T: type 3 code 0 value 819[0-9]$"
    seen "and the same keyboard the key" "$SERIAL" "$G" "^event $K: type 1 code 30 value 1$"
fi
stop_machine
if machine two-tablets -device usb-tablet,bus=xhci.0,display=video0,head=0 -device usb-tablet,bus=xhci.0,display=video0,head=1; then
    T1=$(device "USB Tablet" 1)
    T2=$(device "USB Tablet" 2)
    G=$(mark "$SERIAL")
    probe "$PORT_A" 360,200
    seen "with a tablet bound to each screen, the first screen's pointer reaches the first" "$SERIAL" "$G" "^event $T1: type 3 code 0 value 1638[0-9]$"
    unseen "and not the second" "$SERIAL" "$G" "^event $T2: "
    G=$(mark "$SERIAL")
    probe "$PORT_B" 160,120
    seen "and the second screen's the second" "$SERIAL" "$G" "^event $T2: type 3 code 0 value 819[0-9]$"
    unseen "and not the first" "$SERIAL" "$G" "^event $T1: "

    # --- The session, with a tablet for each screen --------------------------------------
    if heads_session tablets "vnc heads tablets:i:1"; then
        grep -aq "vnc: 2 screens of one computer as one desktop of 1360x480" "$LOG" && pass "QEMU's two screens are one desktop of 1360x480" || { fail "no desktop of 1360x480:"; grep -a "^vnc: " "$LOG" | tail -4; }
        # The second screen's (160, 120) is the desktop's (880, 120).
        M=$(mark "$TRACE") G=$(mark "$SERIAL")
        tap $(at 880 120)
        sleep 1
        seen "a click on the second screen is for the second console" "$TRACE" "$M" "input_event_btn con 1, button left, down 1"
        seen "and reaches the second screen's tablet, a quarter into that screen" "$SERIAL" "$G" "^event $T2: type 3 code 0 value (81[0-9][0-9]|82[0-9][0-9])$"
        seen "with its button" "$SERIAL" "$G" "^event $T2: type 1 code 272 value 1$"
        unseen "the first screen's tablet hears nothing" "$SERIAL" "$G" "^event $T1: "
        G=$(mark "$SERIAL")
        kb +30 -30
        sleep 0.5
        seen "a key reaches the machine's keyboard" "$SERIAL" "$G" "^event [0-9]+: type 1 code 30 value 1$"
        G=$(mark "$SERIAL")
        tap $(at 360 200)
        sleep 1
        seen "a click on the first screen reaches the first screen's tablet, in the middle of it" "$SERIAL" "$G" "^event $T1: type 3 code 0 value (16[23][0-9][0-9])$"
        end_session
    fi
fi
stop_machine

# --- The session, with one tablet for all the screens (nothing said) --------------------
if machine session-one-tablet -device usb-tablet,bus=xhci.0; then
    T=$(device "USB Tablet")
    if heads_session one; then
        # The desktop's (880, 120) is 880/1360 of the tablet's 32767 across (21202),
        # and a quarter of it down.
        M=$(mark "$TRACE") G=$(mark "$SERIAL")
        tap $(at 880 120)
        sleep 1
        seen "a click on the second screen goes through the first screen's connection" "$TRACE" "$M" "input_event_btn con 0, button left, down 1"
        unseen "and none through the second's" "$TRACE" "$M" "input_event_(abs|btn) con 1"
        seen "the one tablet has it at the pointer's place in the whole desktop (21202 of 32767 across)" "$SERIAL" "$G" "^event $T: type 3 code 0 value 2(11[5-9][0-9]|12[0-4][0-9])$"
        seen "and a quarter down" "$SERIAL" "$G" "^event $T: type 3 code 1 value (81[0-9][0-9]|82[0-9][0-9])$"
        G=$(mark "$SERIAL")
        kb +30 -30
        sleep 0.5
        seen "a key reaches the machine's keyboard" "$SERIAL" "$G" "^event [0-9]+: type 1 code 30 value 1$"
        end_session
    fi
fi
stop_machine

finish
