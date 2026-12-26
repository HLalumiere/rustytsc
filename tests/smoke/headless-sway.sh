# Shared by the smoke scripts (scripts/*-smoke.sh), sourced: a headless sway as the
# compositor, and virtual keyboard and pointer helpers to drive it. Set W (a scratch
# folder, wiped) and ROOT (the repository) first. Needs sway, gcc, wayland-scanner, and
# grim to take pictures of the output.

# Every process a smoke run starts carries its SMOKE_RUN (inherited), so the run's
# cleanup signals only those: not your own rustytsc, nor a live run's, though they come
# from the same build folder.
export SMOKE_RUN=${SMOKE_RUN:-$$.$RANDOM}
# smoke_mine ERE: this run's processes whose command line matches.
smoke_mine() {
    local p
    for p in $(pgrep -u "$(id -u)" -f -- "$1"); do
        # (2> first, so that a process gone meanwhile fails quietly: the < reports there.)
        tr '\0' '\n' 2> /dev/null < "/proc/$p/environ" | grep -qxF "SMOKE_RUN=$SMOKE_RUN" && echo "$p"
    done
}
# smoke_kill SIGNAL ERE: signal this run's processes whose command line matches (status
# 1 when there were none).
smoke_kill() {
    local pids
    pids=$(smoke_mine "$2")
    [ -n "$pids" ] && kill "-$1" $pids 2> /dev/null
}
# smoke_term ERE [SECS]: TERM to this run's processes whose command line matches, then
# until they are gone, SECS (1) at most (status 1 when there were none): a stop that
# takes as long as the processes do, not a second each time.
smoke_term() {
    local i
    smoke_kill TERM "$1" || return 1
    for i in $(seq $(( ${2:-1} * 10 ))); do [ -z "$(smoke_mine "$1")" ] && return 0; sleep 0.1; done
    return 0
}
# smoke_child PID: PID is still this script's own child (a pid that ended and was given
# to another program isn't).
smoke_child() { [ -n "${1:-}" ] && [ "$(ps -o ppid= -p "$1" 2> /dev/null | tr -d ' ')" = "$$" ]; }
# smoke_end PID [SECS]: a program the script started (its pid from $!) ended, and gone
# once this returns, so its port and its display are free for the next one: TERM, and
# KILL after SECS (5). Woken first: a TERM to one that was stopped (kill -STOP) waits
# until it goes on, and it would outlive the run, frozen, with its port.
smoke_end() {
    local i
    if smoke_child "${1:-}"; then
        kill -TERM "$1" 2> /dev/null
        kill -CONT "$1" 2> /dev/null
        for i in $(seq $(( ${2:-5} * 10 ))); do smoke_child "$1" || break; sleep 0.1; done
        smoke_child "$1" && kill -KILL "$1" 2> /dev/null
    fi
    [ -z "${1:-}" ] || wait "$1" 2> /dev/null
    return 0
}
# smoke_watchdog SECS: past SECS, the script is sent TERM (its trap stops what it
# started). Sets WATCHDOG; `kill $WATCHDOG` takes it away, its sleep with it. One that
# outlived its script (killed outright, with no cleanup) signals nothing: by then the
# script's pid may be another process's.
smoke_watchdog() {
    local self=$$
    (
        trap 'kill $s 2> /dev/null; exit 0' TERM HUP
        sleep "$1" &
        s=$!
        wait $s
        # (Read here: inside $(...), BASHPID would be that subshell's.)
        me=$BASHPID
        # Still the script: it carries this run's SMOKE_RUN (a script inside headless-env
        # had it from its start), or, run bare (it set SMOKE_RUN itself, so its starting
        # environment can't show it), it is still this watchdog's parent (a dead parent's
        # children are adopted at once, so a reused pid never is).
        if tr '\0' '\n' 2> /dev/null < "/proc/$self/environ" | grep -qxF "SMOKE_RUN=$SMOKE_RUN" \
            || [ "$(sed 's/.*) //' "/proc/$me/stat" | cut -d' ' -f2)" = "$self" ]; then
            echo "FAIL: over $(( $1 / 60 )) minutes, stopping"
            kill -TERM "$self"
        fi
    ) &
    WATCHDOG=$!
}

# The output's size; clicks are in its pixels.
SWAY_W=1600
SWAY_H=1000

# Build the helpers into $W: vk (keys) and vp (clicks).
smoke_build_helpers() {
    local xml
    xml=$(ls -d "$HOME"/.cargo/registry/src/*/wayland-protocols-wlr-*/wlr-protocols/unstable/wlr-virtual-pointer-unstable-v1.xml 2>/dev/null | head -1)
    [ -n "$xml" ] || { echo "no wlr-virtual-pointer-unstable-v1.xml in the cargo registry (build the workspace first)"; return 2; }
    (
        cd "$W" || exit 2
        wayland-scanner client-header "$ROOT/tests/smoke/virtual-keyboard-unstable-v1.xml" vk-client.h &&
            wayland-scanner private-code "$ROOT/tests/smoke/virtual-keyboard-unstable-v1.xml" vk-protocol.c &&
            wayland-scanner client-header "$xml" vp-client.h &&
            wayland-scanner private-code "$xml" vp-protocol.c &&
            gcc -O1 -I. -o vk "$ROOT/tests/smoke/vk.c" vk-protocol.c $(pkg-config --cflags --libs wayland-client) &&
            gcc -O1 -I. -o vp "$ROOT/tests/smoke/vp.c" vp-protocol.c $(pkg-config --cflags --libs wayland-client)
    ) || return 2
}

# Start sway with the config lines given on stdin added; exports WAYLAND_DISPLAY.
# It draws in software, so that the runs are the same everywhere. SMOKE_RENDERER=gles2 has
# it use this machine's GPU, and the programs in it with it: what they share as dmabufs
# (a tab's pictures) can only be tried there.
smoke_start_sway() {
    pkill -f "sway -d -c $W/sway.cfg" 2>/dev/null && sleep 0.5
    {
        echo "output HEADLESS-1 resolution ${SWAY_W}x${SWAY_H}"
        echo "default_border none"
        cat
    } > "$W/sway.cfg"
    (
        unset WAYLAND_DISPLAY DISPLAY
        export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=${SMOKE_RENDERER:-pixman}
        # (--unsupported-gpu: sway won't start with NVIDIA's driver without it.)
        setsid nohup sway -d -c "$W/sway.cfg" --unsupported-gpu > "$W/sway.log" 2>&1 < /dev/null &
    )
    for _ in $(seq 50); do grep -q "Running compositor on wayland display" "$W/sway.log" && break; sleep 0.2; done
    WAYLAND_DISPLAY=$(grep -o "Running compositor on wayland display '[^']*'" "$W/sway.log" | grep -o "wayland-[0-9]*")
    [ -n "$WAYLAND_DISPLAY" ] || { echo "sway didn't start (see $W/sway.log)"; return 2; }
    export WAYLAND_DISPLAY
    unset DISPLAY
    # Its IPC socket, for swaymsg (closing a window as its close button does, listing them).
    SWAYSOCK=$XDG_RUNTIME_DIR/sway-ipc.$(id -u).$(pgrep -f "sway -d -c $W/sway.cfg" | head -1).sock
    export SWAYSOCK
}

# The titles of the windows on the output, one a line.
smoke_windows() {
    swaymsg -t get_tree | grep -o '"name": "[^"]*"' | sed 's/"name": "//; s/"$//' | grep -vE '^(root|__i3|__i3_scratch|HEADLESS-1|[0-9]+)$'
}

# smoke_window_x TITLE: the left edge of that window.
smoke_window_x() {
    swaymsg -t get_tree | python3 -c '
import json, sys
def walk(n):
    if n.get("name") == sys.argv[1] and n.get("pid"):
        print(n["rect"]["x"]); sys.exit()
    for c in n.get("nodes", []) + n.get("floating_nodes", []):
        walk(c)
walk(json.load(sys.stdin))' "$1"
}

smoke_stop_sway() {
    pkill -f "sway -d -c $W/sway.cfg" 2>/dev/null
}

# tap X Y [CLICKS]: click there (2: a double click) and go on: for a click whose effect
# the next lines wait for (a line in a log, a window). The pointer's own pauses are in it
# (vp.c): the compositor has passed the click on by the time it returns.
tap() {
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" "$1" "$2" 272 "${3:-1}"
}
# click X Y [CLICKS]: tap, then a second, for what gives no sign to wait for (a menu
# opening, a page changing before the next click or picture).
click() {
    tap "$@"
    sleep 1
}

# Keys through the virtual keyboard (evdev codes, the "pc+us" keymap of vk.c). Each run
# starts with an empty modifiers event and a pause: wlroots takes a new virtual keyboard's
# first event as its switch to it.
# key CODE...: those keys, pressed and released one after the other.
key() {
    local a=(m0 s300) c
    for c in "$@"; do a+=("+$c" "-$c" s150); done
    timeout 20 "$W/vk" "${a[@]}" s200
}
# alt CODE: Alt and that key (a mnemonic: the button whose label underlines its letter).
alt() {
    timeout 10 "$W/vk" m0 s300 +56 m8 s100 "+$1" "-$1" m0 -56 s300
}
# type_text TEXT: letters, digits, space and - . / _ : @ (US layout).
type_text() {
    local a=(m0 s300) i ch c shift
    local -A code=([a]=30 [b]=48 [c]=46 [d]=32 [e]=18 [f]=33 [g]=34 [h]=35 [i]=23 [j]=36 [k]=37 [l]=38 [m]=50
        [n]=49 [o]=24 [p]=25 [q]=16 [r]=19 [s]=31 [t]=20 [u]=22 [v]=47 [w]=17 [x]=45 [y]=21 [z]=44
        [1]=2 [2]=3 [3]=4 [4]=5 [5]=6 [6]=7 [7]=8 [8]=9 [9]=10 [0]=11 [" "]=57 [-]=12 [.]=52 [/]=53)
    for (( i = 0; i < ${#1}; i++ )); do
        ch=${1:i:1}
        shift=
        case $ch in
            [A-Z]) c=${code[${ch,,}]}; shift=1 ;;
            _) c=12; shift=1 ;;
            :) c=39; shift=1 ;;
            @) c=3; shift=1 ;;
            *) c=${code[$ch]:-} ;;
        esac
        [ -n "$c" ] || { echo "type_text: can't type '$ch'"; return 2; }
        # No pause between the letters: vk sends each event on its own, 30 ms apart.
        if [ -n "$shift" ]; then a+=(+42 m1 "+$c" "-$c" m0 -42); else a+=("+$c" "-$c"); fi
    done
    timeout 60 "$W/vk" "${a[@]}" s200
}

# shot FILE: a picture of the output (half size).
shot() {
    grim -s 0.5 "$1"
}

# The manager's tab bar, with one tab or more: its buttons sit at its right end. Both
# smoke scripts click these; a change to the buttons moves them (check with a picture).
BAR_Y=68
CAD_X=1536
STATS_X=1572
