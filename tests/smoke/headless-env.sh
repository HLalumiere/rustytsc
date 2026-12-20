#!/usr/bin/env bash
# Run a command on a desktop of its own, with nothing of yours: the smoke tests' and CI's
# environment (docs/SMOKE-PLAN.md).
#
#   tests/smoke/headless-env.sh [--keep] COMMAND [ARGS...]
#
# - a private D-Bus session bus (dbus-run-session);
# - throwaway XDG_CONFIG_HOME, XDG_DATA_HOME, XDG_STATE_HOME and XDG_CACHE_HOME, and a
#   private XDG_RUNTIME_DIR, so remembered consent, saved certificates and the keyring are
#   the run's own (HOME stays: the build and the test server live under ~/.cache);
# - an unlocked throwaway keyring (gnome-keyring-daemon --unlock), so nothing asks;
# - PipeWire with a null sink and a virtual microphone, where it's installed (else the
#   sound server PULSE_SERVER names, such as WSLg's);
# - a headless sway (tests/smoke/headless-sway.sh), with WAYLAND_DISPLAY and SWAYSOCK set.
#
# It exits with the command's status. The folder (/tmp/rt-headless.*) is removed after,
# unless --keep. RT_HEADLESS_DIR names it for the command.
if [ -z "${RT_HEADLESS_BUS:-}" ]; then
    command -v dbus-run-session > /dev/null || { echo "headless-env: dbus-run-session is missing (apt install dbus)"; exit 2; }
    # Left out: the bus's own chatter, and desktop services it starts for the app (the
    # portal, accessibility) talking about what this desktop lacks.
    RT_HEADLESS_BUS=1 exec dbus-run-session -- bash "$0" "$@" \
        2> >(grep --line-buffered -v "^dbus-daemon\[\|xdg-desktop-portal\|SpiRegistry\|^Gdk-Message: .*Error reading events from display\|^Ignoring invalid max threads\|pw.conf .*client.conf\|^$" >&2)
fi
# All in a function: bash reads it whole before it runs, so the file can change meanwhile.
main() {
    set -u
    KEEP=
    [ "${1:-}" = --keep ] && { KEEP=1; shift; }
    [ $# -gt 0 ] || { echo "usage: tests/smoke/headless-env.sh [--keep] COMMAND [ARGS...]"; exit 2; }
    ROOT=$(cd "$(dirname "$0")/../.." && pwd)
    HEADLESS=$(mktemp -d /tmp/rt-headless.XXXXXX)
    export RT_HEADLESS_DIR=$HEADLESS
    mkdir -p "$HEADLESS"/{config,data,state,cache,sway} && mkdir -m 0700 "$HEADLESS/run"
    export XDG_CONFIG_HOME=$HEADLESS/config XDG_DATA_HOME=$HEADLESS/data XDG_STATE_HOME=$HEADLESS/state
    export XDG_CACHE_HOME=$HEADLESS/cache XDG_RUNTIME_DIR=$HEADLESS/run
    unset DISPLAY WAYLAND_DISPLAY SWAYSOCK GNOME_KEYRING_CONTROL SSH_AUTH_SOCK
    # The bus started with the caller's environment: the services it starts for the app
    # (the portal, the keyring's prompter, dconf) get these folders and no display instead.
    activation() { dbus-update-activation-environment "$@" 2> /dev/null || echo "headless-env: couldn't set the bus's environment"; }
    activation XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME XDG_RUNTIME_DIR DISPLAY= WAYLAND_DISPLAY=
    PIDS=()

    stop() {
        [ -n "${W:-}" ] && smoke_stop_sway
        for p in "${PIDS[@]}"; do kill "$p" 2> /dev/null; done
        pkill -u "$(id -u)" -f "gnome-keyring-daemon.*$HEADLESS" 2> /dev/null
        # The document portal mounts its folder in the runtime folder.
        if mountpoint -q "$HEADLESS/run/doc" 2> /dev/null; then
            fusermount3 -u -z "$HEADLESS/run/doc" 2> /dev/null || fusermount -u -z "$HEADLESS/run/doc" 2> /dev/null
        fi
        if [ -n "$KEEP" ]; then echo "headless-env: kept $HEADLESS"; else rm -rf "$HEADLESS"; fi
    }
    trap 'stop; exit 130' INT TERM

    # The keyring: a new login keyring in the throwaway data folder, unlocked with a password
    # nobody needs to type. Its control socket goes in the private runtime folder.
    if command -v gnome-keyring-daemon > /dev/null; then
        # --unlock makes and opens the keyring; --start then puts its Secret Service on the
        # bus (else the bus would start a second daemon that asks for a password).
        eval "$(printf 'rustytsc-smoke' | gnome-keyring-daemon --unlock --components=secrets --control-directory="$HEADLESS/run/keyring" 2> "$HEADLESS/keyring.log")"
        export GNOME_KEYRING_CONTROL
        eval "$(gnome-keyring-daemon --start --components=secrets --control-directory="$HEADLESS/run/keyring" 2>> "$HEADLESS/keyring.log")"
        gdbus call --session --dest org.freedesktop.secrets --object-path /org/freedesktop/secrets \
            --method org.freedesktop.DBus.Peer.Ping > /dev/null 2>> "$HEADLESS/keyring.log" \
            || echo "headless-env: the keyring didn't come up (see $HEADLESS/keyring.log)"
    else
        echo "headless-env: no gnome-keyring-daemon: cases that save credentials will fail"
    fi

    # Sound: PipeWire on the private runtime folder, a sink that plays to nowhere and a
    # microphone that records silence. Without it, the sound server named in PULSE_SERVER
    # (WSLg's), if any, stays: with none, the microphone's backend logs errors.
    if command -v pipewire > /dev/null && command -v wireplumber > /dev/null; then
        unset PULSE_SERVER
        pipewire > "$HEADLESS/pipewire.log" 2>&1 & PIDS+=($!)
        sleep 0.5
        wireplumber > "$HEADLESS/wireplumber.log" 2>&1 & PIDS+=($!)
        command -v pipewire-pulse > /dev/null && { pipewire-pulse > "$HEADLESS/pipewire-pulse.log" 2>&1 & PIDS+=($!); }
        sleep 1
        pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=smoke-sink media.class=Audio/Sink object.linger=true audio.position=[ FL FR ] }' > /dev/null 2>&1
        pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=smoke-mic media.class=Audio/Source/Virtual object.linger=true audio.position=[ MONO ] }' > /dev/null 2>&1
    fi

    # The compositor: headless-sway.sh keeps its files in $W.
    W=$HEADLESS/sway
    source "$ROOT/tests/smoke/headless-sway.sh"
    smoke_start_sway < /dev/null || { W=; stop; exit 2; }
    activation WAYLAND_DISPLAY SWAYSOCK

    "$@"
    STATUS=$?
    stop
    exit $STATUS
}
main "$@"
