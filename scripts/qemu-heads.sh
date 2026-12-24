#!/usr/bin/env bash
# The screens of one QEMU machine as one session ("vnc heads"), against a real QEMU:
# where QEMU sends what each screen's connection gives it, and that the session's two
# ways to send the pointer reach the device they are meant for. No remote computer.
#
# The machine has two screens (virtio-vga with two outputs) and a VNC display for each
# (-vnc ...,head=N, ports 5970 and 5971, no password, this machine only). Its system is
# one small program (tests/qemu/init.c, the init of an initramfs under Ubuntu's kernel):
# it loads the input drivers and writes on the serial line every event of every input
# device. QEMU's own trace says which screen's console each event was for. Neither
# screen shows a desktop: the first has the firmware's text (720x400), the second
# QEMU's "not active" picture (640x480).
#
# What it checks:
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
#   gzip. Not one of scripts/smoke.sh's: CI's runners have no QEMU. Without QEMU and
#   without --fetch it says so and checks nothing (exit 0).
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
[ -r "${KERNEL:-}" ] || { echo "SKIP: no kernel under $Q/guest/boot (--fetch gets one): nothing checked"; exit 0; }
V=${KERNEL##*/vmlinuz-}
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
for tool in gcc cpio gzip swaymsg python3; do command -v "$tool" > /dev/null || { echo "$tool is missing"; exit 2; }; done

stop_machine() { [ -n "${QEMU_PID:-}" ] && kill "$QEMU_PID" 2> /dev/null && wait "$QEMU_PID" 2> /dev/null; QEMU_PID=; }
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    kb_stop
    drop_pointer
    smoke_term "^$BIN/rustytsc-session "
    smoke_kill KILL "^$BIN/rustytsc-session "
    stop_machine
    smoke_stop_sway
}
trap 'echo "interrupted: stopping the session, QEMU and sway"; stop; exit 130' INT TERM HUP
trap stop EXIT

rm -rf "$W"
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; exit 2; }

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
    # session NAME LINE...: the two screens as one session, signed in, its window there.
    # Sets SPID, LOG and the window's box WX WY WW WH.
    session() {
        local name=$1 i
        shift
        LOG=$W/$name.log
        { printf 'full address:s:vnc://127.0.0.1:%s\nscreen mode id:i:1\nvnc allow none:i:1\nvnc heads:s:%s\n' "$PORT_A" "$PORT_B"; printf '%s\n' "$@"; } > "$W/$name.rustytsc"
        setsid timeout 120 "$BIN/rustytsc-session" "$W/$name.rustytsc" --trust-file --debug=vnc < /dev/null > "$LOG" 2>&1 &
        SPID=$!
        for i in $(seq 150); do grep -aq "signed in to the remote computer\|^Connection failed\|panicked" "$LOG" && break; sleep 0.2; done
        grep -aq "signed in to the remote computer" "$LOG" || { fail "$name: no sign-in"; tail -5 "$LOG"; return 1; }
        for i in $(seq 50); do read -r WX WY WW WH <<< "$(swaymsg -t get_tree | python3 "$W/wins.py" "$APP_ID" | head -1)"; [ -n "${WH:-}" ] && break; sleep 0.2; done
        [ -n "${WH:-}" ] || { fail "$name: no window"; return 1; }
        sleep 1.5
        read -r WX WY WW WH <<< "$(swaymsg -t get_tree | python3 "$W/wins.py" "$APP_ID" | head -1)"
    }
    end_session() {
        local i
        swaymsg "[app_id=\"$APP_ID\"] kill" > /dev/null 2>&1
        for i in $(seq 50); do kill -0 "$SPID" 2> /dev/null || break; sleep 0.2; done
        kill -0 "$SPID" 2> /dev/null && { fail "$(basename "$LOG" .log): still running 10 s after closing the window"; kill "$SPID" 2> /dev/null; }
        wait "$SPID" 2> /dev/null
    }
    # at X Y: the output's pixel for the 1360x480 desktop's pixel, in the window as it is.
    at() { echo "$(( WX + $1 * WW / 1360 )) $(( WY + $2 * WH / 480 ))"; }
    if session tablets "vnc heads tablets:i:1"; then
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
if [ -n "${SWAYSOCK:-}" ] && machine session-one-tablet -device usb-tablet,bus=xhci.0; then
    T=$(device "USB Tablet")
    if session one; then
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

[ "$FAILED" = 0 ] && echo "qemu-heads: all passed" || echo "qemu-heads: FAILED"
exit "$FAILED"
