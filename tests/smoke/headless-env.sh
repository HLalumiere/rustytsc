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
#   sound server PULSE_SERVER names, such as WSLg's): those two only, WirePlumber's
#   device monitors (ALSA, BlueZ, V4L2, libcamera) off and no system bus, so your
#   speakers, microphone, headset and camera never join; the two are the defaults, and
#   PULSE_SINK=smoke-sink and PULSE_SOURCE=smoke-mic name them for the command;
# - a headless sway (tests/smoke/headless-sway.sh), with WAYLAND_DISPLAY and SWAYSOCK set;
# - a SMOKE_RUN of its own, which everything the run starts carries (see headless-sway.sh).
#
# It exits with the command's status. Whatever ends it (the command's end, an error, an
# interrupt, a hangup) stops what it started and removes the folder (/tmp/rt-headless.*).
# With --keep, all of it stays once the command ends: the bus, the keyring, PipeWire,
# sway and the folder, and whatever the command left running (its app, sessions, sway or
# server), until Ctrl+C (or a TERM or a hangup) ends the lot and leaves only the folder.
# RT_HEADLESS_DIR names the folder for the command.
# Not isolated: HOME (the build and the test server's cache), the network, and the
# system bus for what the session bus starts (only PipeWire is kept off it).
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
    # A run of its own, whatever the caller had: what it ends (see stop) is only this run's.
    export SMOKE_RUN=$$.$RANDOM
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
    # The bus and dbus-run-session (this shell's parent), for a hangup (see stop).
    DRS=$PPID
    BUS_PID=$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetConnectionUnixProcessID org.freedesktop.DBus 2> /dev/null \
        | grep -o '[0-9]\+' | tail -n 1)
    # The processes the bus started for the app: they carry the run's runtime folder.
    run_services() {
        local p
        for p in $(pgrep -u "$(id -u)" .); do
            [ "$p" = $$ ] && continue
            tr '\0' '\n' 2> /dev/null < "/proc/$p/environ" | grep -qxF "XDG_RUNTIME_DIR=$HEADLESS/run" && echo "$p"
        done
    }
    PIDS=()
    KEPT=
    STATUS=130

    # Once: a signal's trap runs it, then the exit's.
    stop() {
        [ -n "${STOPPED:-}" ] && return 0; STOPPED=1; trap "" INT TERM HUP
        # Kept, then ended: what the command left running goes first, while its bus is
        # still there (every process of this run carries its SMOKE_RUN; this shell's own
        # environment, from before it set one, doesn't).
        if [ -n "$KEPT" ]; then
            left=$(smoke_mine . | grep -vxF "$$")
            [ -n "$left" ] && { kill $left 2> /dev/null; sleep 1; }
        fi
        [ -n "${W:-}" ] && smoke_stop_sway
        for p in "${PIDS[@]}"; do kill "$p" 2> /dev/null; done
        pkill -u "$(id -u)" -f "gnome-keyring-daemon.*$HEADLESS" 2> /dev/null
        # What the bus started for the app (the portal, accessibility's own bus, a keyring
        # asked for late): those got the run's runtime folder (see activation above).
        left=$(run_services)
        [ -n "$left" ] && kill $left 2> /dev/null
        # Hung up, dbus-run-session may be gone before it ended the bus (a HUP only makes
        # a dbus-daemon reload): then this shell has another parent, and ends the bus itself.
        [ -n "${BUS_PID:-}" ] && [ "$(sed 's/.*) //' /proc/$$/stat | cut -d' ' -f2)" != "$DRS" ] \
            && kill "$BUS_PID" 2> /dev/null
        # The document portal mounts its folder in the runtime folder.
        if mountpoint -q "$HEADLESS/run/doc" 2> /dev/null; then
            fusermount3 -u -z "$HEADLESS/run/doc" 2> /dev/null || fusermount -u -z "$HEADLESS/run/doc" 2> /dev/null
        fi
        if [ -n "$KEEP" ]; then echo "headless-env: kept $HEADLESS"; else rm -rf "$HEADLESS"; fi
    }
    # Interrupted, hung up, or ended any other way (an error under set -u, an exit):
    # nothing of the run is left behind.
    trap 'stop; exit 130' INT TERM HUP
    trap stop EXIT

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
        # Those two devices only. WirePlumber would otherwise bring this machine's own in
        # (its ALSA, BlueZ, V4L2 and libcamera monitors), and they would outrank a null
        # sink as the defaults. Its config folder is the throwaway one. WirePlumber 0.4
        # (Ubuntu 24.04 has 0.4.17) merges the *.lua.d folders of every config folder by
        # file name: ours come after the packaged 50-*-config.lua, which turn the monitors
        # on, and before 90-enable-all.lua, which starts what is still on. 0.5 reads the
        # wireplumber.conf.d fragment, its profile's features turned off. Each version
        # ignores the other's files.
        local wp=$XDG_CONFIG_HOME/wireplumber
        mkdir -p "$wp/main.lua.d" "$wp/bluetooth.lua.d" "$wp/wireplumber.conf.d"
        printf '%s\n' "alsa_monitor.enabled = false" "v4l2_monitor.enabled = false" \
            "libcamera_monitor.enabled = false" > "$wp/main.lua.d/51-smoke-no-devices.lua"
        printf '%s\n' "bluez_monitor.enabled = false" "bluez_midi_monitor.enabled = false" \
            > "$wp/bluetooth.lua.d/51-smoke-no-devices.lua"
        cat > "$wp/wireplumber.conf.d/51-smoke-no-devices.conf" <<'CONF'
wireplumber.profiles = {
  main = {
    monitor.alsa = disabled
    monitor.alsa-midi = disabled
    monitor.bluez = disabled
    monitor.bluez-midi = disabled
    monitor.v4l2 = disabled
    monitor.libcamera = disabled
  }
}
CONF
        # No system bus either (BlueZ, logind and RTKit are there): what reaches past the
        # run fails instead.
        local nosys=unix:path=/nonexistent
        DBUS_SYSTEM_BUS_ADDRESS=$nosys pipewire > "$HEADLESS/pipewire.log" 2>&1 & PIDS+=($!)
        sleep 0.5
        DBUS_SYSTEM_BUS_ADDRESS=$nosys wireplumber > "$HEADLESS/wireplumber.log" 2>&1 & PIDS+=($!)
        command -v pipewire-pulse > /dev/null && { DBUS_SYSTEM_BUS_ADDRESS=$nosys pipewire-pulse > "$HEADLESS/pipewire-pulse.log" 2>&1 & PIDS+=($!); }
        sleep 1
        pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=smoke-sink media.class=Audio/Sink object.linger=true audio.position=[ FL FR ] }' > /dev/null 2>&1
        pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=smoke-mic media.class=Audio/Source/Virtual object.linger=true audio.position=[ MONO ] }' > /dev/null 2>&1
        # They are the defaults: chosen by name, as wpctl and pactl set-default do, in
        # WirePlumber's "default" metadata (once its metadata module is up), and checked
        # in the default it then picks.
        pw_default() {
            local _
            for _ in $(seq 25); do
                pw-metadata 0 "default.configured.$1" "{ \"name\": \"$2\" }" Spa:String:JSON > /dev/null 2>&1
                pw-metadata 0 "default.$1" 2> /dev/null | grep -qF "\"$2\"" && return 0
                sleep 0.2
            done
            echo "headless-env: $2 isn't the default $1 (see $HEADLESS/wireplumber.log)"
        }
        pw_default audio.sink smoke-sink
        pw_default audio.source smoke-mic
        # And named for PulseAudio clients, whatever the defaults say.
        export PULSE_SINK=smoke-sink PULSE_SOURCE=smoke-mic
    fi

    # The compositor: headless-sway.sh keeps its files in $W.
    W=$HEADLESS/sway
    source "$ROOT/tests/smoke/headless-sway.sh"
    smoke_start_sway < /dev/null || { W=; stop; exit 2; }
    activation WAYLAND_DISPLAY SWAYSOCK

    "$@"
    STATUS=$?
    if [ -n "$KEEP" ]; then
        # Kept: all of it stays usable for what the command left running, until Ctrl+C
        # (or a TERM, a hangup) ends it; the exit then is still the command's status.
        echo "headless-env: DBUS_SESSION_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS"
        echo "headless-env: WAYLAND_DISPLAY=$WAYLAND_DISPLAY SWAYSOCK=$SWAYSOCK (its own sway; the command's, if any, is the one it printed)"
        echo "headless-env: the folder: $HEADLESS"
        echo "kept: Ctrl+C ends it"
        KEPT=1
        trap 'stop; exit $STATUS' INT TERM HUP
        # A background sleep ignores Ctrl+C (no job control here), so the trap ends it.
        sleep infinity & PIDS+=($!)
        wait $!
    fi
    stop
    exit $STATUS
}
main "$@"
