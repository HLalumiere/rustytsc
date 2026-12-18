# Shared by the smoke scripts (scripts/*-smoke.sh), sourced: a headless sway as the
# compositor, and virtual keyboard and pointer helpers to drive it. Set W (a scratch
# folder, wiped) and ROOT (the repository) first. Needs sway, gcc, wayland-scanner, and
# grim to take pictures of the output.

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
smoke_start_sway() {
    pkill -f "sway -d -c $W/sway.cfg" 2>/dev/null && sleep 0.5
    {
        echo "output HEADLESS-1 resolution ${SWAY_W}x${SWAY_H}"
        echo "default_border none"
        cat
    } > "$W/sway.cfg"
    (
        unset WAYLAND_DISPLAY DISPLAY
        export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman
        setsid nohup sway -d -c "$W/sway.cfg" > "$W/sway.log" 2>&1 < /dev/null &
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

# click X Y [CLICKS]: click there (2: a double click), then wait a second.
click() {
    timeout 20 "$W/vp" "$SWAY_W" "$SWAY_H" "$1" "$2" 272 "${3:-1}"
    sleep 1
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
