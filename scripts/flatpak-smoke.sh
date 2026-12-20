#!/usr/bin/env bash
# Smoke test for the notification area's icon in the Flatpak, without anyone: the
# installed Flatpak io.github.hlalumiere.rustytsc, run with `flatpak run` on a private
# session bus, minimizes its dialog to a stand-in notification area
# (tests/smoke/fake-sni-watcher.py). The Flatpak's bus proxy lets it own no
# org.kde.StatusNotifierItem-PID-N (the manifest has no --own-name), so the icon must be
# registered by its connection's unique name (review fix c3db6d5). The live case
# (tests/live/cases.toml) it stands in for:
#   R13  in the Flatpak, minimized to the notification area:
#        1. the icon registers by a unique name (:1.N), not a well-known one;
#        2. the notification area sees it: listed by the watcher, its properties read
#           back over the bus (its id and 64x64 icon), and the dialog hidden there;
#        3. the app doesn't try to own the well-known name: the bus proxy refused it
#           nothing (its log, flatpak run --log-session-bus), and no
#           org.kde.StatusNotifierItem-* ever had an owner on the bus;
#        4. clicking the icon brings the dialog back, and the icon goes.
# What stays live: a real panel (KDE's, GNOME's AppIndicator extension) showing it, and
# its menu and looks.
#
# Usage: scripts/flatpak-smoke.sh [--keep]
#   The Flatpak comes from the user or the system installation (FLATPAK_USER_DIR, taken
#   before anything changes XDG_DATA_HOME). It runs with a throwaway HOME (its app.toml
#   in $SMOKE_DIR/home/.var/app/...), on a bus of the script's own with no services to
#   start, and an X server (Xvfb, its --socket=x11 added: GtkApplication exports window
#   actions on X11 and Wayland only, not on GTK's broadway) or, without Xvfb, a headless
#   sway. The dialog's minimize-to-tray action is activated over the bus, as its minimize
#   button does.
#   RUSTYTSC=PATH runs that binary instead (the debug build), inside
#   tests/smoke/headless-env.sh, behind xdg-dbus-proxy given the manifest's bus rules
#   (packaging/io.github.hlalumiere.rustytsc.yml) as flatpak gives them: the same check
#   of the same logic, without a Flatpak build.
#   CASES="R13" runs only those (it is the only one). Logs in /tmp/rt-flatpak (SMOKE_DIR).
#   FLATPAK_SMOKE_TOOLS=runtime takes the bus daemon, python3 with GObject and gdbus from
#   the app's runtime (flatpak run --command=... org.gnome.Platform) even where this
#   machine has them; each one this machine lacks comes from there anyway (CI's
#   container has none of them). FLATPAK_RUN_ARGS adds options to the app's flatpak run.
#   The controls: FLATPAK_SMOKE_BREAK=refuse (the stand-in refuses the icon: 1, 2 and 4
#   fail); a build from before the fix (0.86.3) fails 1 to 4, and with
#   FLATPAK_RUN_ARGS=--own-name=org.kde.* (the name allowed) it registers by that name
#   (1 and 3 fail).
#   Without flatpak, the app, its runtime or a display, it skips, unless
#   SMOKE_REQUIRE_FLATPAK is set (CI sets it), where it fails. Interrupted (INT, TERM, a
#   hangup), past 3 minutes, or ended early by an error, it stops what it started;
#   --keep leaves it all running until Ctrl+C. Exits 0 when all passed (or skipped), 1
#   when a check failed, 2 when it couldn't run.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
APP_ID=io.github.hlalumiere.rustytsc
MANIFEST=$ROOT/packaging/$APP_ID.yml
# The user installation, from before headless-env's throwaway XDG_DATA_HOME.
if [ -z "${FLATPAK_USER_DIR:-}" ]; then
    if [ -n "${RT_HEADLESS_DIR:-}" ]; then FLATPAK_USER_DIR=$HOME/.local/share/flatpak; else FLATPAK_USER_DIR=${XDG_DATA_HOME:-$HOME/.local/share}/flatpak; fi
fi
export FLATPAK_USER_DIR
# The debug build: inside the headless environment, as the other smoke scripts.
if [ -n "${RUSTYTSC:-}" ] && [ -z "${RT_HEADLESS_DIR:-}" ]; then
    [ "${1:-}" = --keep ] && exec bash "$ROOT/tests/smoke/headless-env.sh" --keep bash "$0" "$@"
    exec bash "$ROOT/tests/smoke/headless-env.sh" bash "$0" "$@"
fi
KEEP=${1:-}
W=${SMOKE_DIR:-/tmp/rt-flatpak}
FAILED=0
SKIPPED=0
WATCH=
BUS=
XVFB=
APP=
PROXY=
SWAY=
KEPT=
source "$ROOT/tests/smoke/headless-sway.sh"

pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILED=1; }
skip() { echo "SKIP: $*"; SKIPPED=1; }
want() { [ -z "${CASES:-}" ] || [[ " $CASES " == *" $1 "* ]]; }
# cannot WHY: R13 can't run here: a SKIP, or a FAIL where SMOKE_REQUIRE_FLATPAK is set.
cannot() {
    if [ -n "${SMOKE_REQUIRE_FLATPAK:-}" ]; then fail "R13: $1, where SMOKE_REQUIRE_FLATPAK requires it"; else skip "R13 ($1)"; fi
    echo "some skipped or failed (logs in $W)"
    [ $FAILED = 0 ] && exit 0 || exit 1
}

want R13 || { echo "nothing to run (CASES=$CASES)"; exit 0; }
if [ -n "${RUSTYTSC:-}" ]; then
    [ -x "$RUSTYTSC" ] || { echo "$RUSTYTSC is missing: scripts/cargo.sh build -p rustytsc"; exit 2; }
    command -v xdg-dbus-proxy > /dev/null || cannot "no xdg-dbus-proxy (apt install xdg-dbus-proxy) for the Flatpak's bus rules"
else
    command -v flatpak > /dev/null || cannot "no flatpak"
    flatpak info "$APP_ID" > /dev/null 2>&1 || cannot "the Flatpak $APP_ID isn't installed (flatpak --user install rustytsc.flatpak)"
fi

# Once: a signal's trap runs it, then the exit's.
stop() {
    trap "" INT TERM HUP
    [ -n "${STOPPED:-}" ] && return 0; STOPPED=1
    kill "${WATCHDOG:-}" 2> /dev/null
    # The app (with --die-with-parent, what flatpak started for it goes with it), then
    # what the run's tools left: only this run's (smoke_kill).
    [ -n "$APP" ] && kill "$APP" 2> /dev/null
    [ -n "${RUSTYTSC:-}" ] && smoke_kill TERM "^$RUSTYTSC( |$)"
    sleep 0.5
    [ -n "$WATCH" ] && kill "$WATCH" 2> /dev/null
    [ -n "$PROXY" ] && kill "$PROXY" 2> /dev/null
    smoke_kill TERM "^(bwrap |xdg-dbus-proxy|rustytsc( |$)|python3 .*fake-sni-watcher|gdbus )"
    [ -n "$BUS" ] && kill "$BUS" 2> /dev/null
    smoke_kill TERM "^dbus-daemon --config-file=$W/"
    [ -n "$XVFB" ] && kill "$XVFB" 2> /dev/null
    [ -n "$SWAY" ] && smoke_stop_sway
    [ -n "$KEPT" ] && kill "$KEPT" 2> /dev/null
    return 0
}
trap 'echo "interrupted: stopping the app, the bus and the display"; stop; exit 130' INT TERM HUP
trap stop EXIT
smoke_watchdog 180

rm -rf "$W"
# Made afresh and ours alone: a folder of that name that someone else made first
# (rm can't remove it from /tmp) stops the run instead of being used.
mkdir -m 700 "$W" || { echo "can't make $W afresh (someone else's?): remove it or set SMOKE_DIR"; stop; exit 2; }
mkdir -p "$W/home" "$W/config/rustytsc"
# Outside headless-env, nothing of yours from here on: a runtime folder of the run's own,
# and no session bus nor display until the run makes its own (flatpak run would otherwise
# reach your session bus, and start services there).
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    mkdir -m 0700 "$W/run"
    export XDG_RUNTIME_DIR=$W/run
    unset DBUS_SESSION_BUS_ADDRESS WAYLAND_DISPLAY DISPLAY SWAYSOCK
fi

# The app's runtime: where the tools this machine lacks come from.
if [ -z "${RUSTYTSC:-}" ]; then
    RT_REF=$(flatpak info "$APP_ID" | sed -n 's/^ *Runtime: *//p')
else
    RT_REF=$(sed -n 's/^runtime: *//p' "$MANIFEST")//$(sed -n 's/^runtime-version: *"\{0,1\}\([^"]*\)"\{0,1\}/\1/p' "$MANIFEST")
fi
declare -A FROM
for t in dbus-daemon python3 gdbus; do
    FROM[$t]=runtime
    [ "${FLATPAK_SMOKE_TOOLS:-}" = runtime ] && continue
    command -v "$t" > /dev/null || continue
    [ "$t" = python3 ] && ! python3 -c 'import gi; gi.require_version("Gio", "2.0")' 2> /dev/null && continue
    FROM[$t]=host
done
if [[ " ${FROM[*]} " == *" runtime "* ]] && ! HOME=$W/home flatpak run --no-a11y-bus --command=true "$RT_REF" 2> /dev/null; then
    cannot "the tools come from the runtime $RT_REF, which doesn't run here"
fi
# tool NAME: the command for NAME, in T (an array): this machine's, or the runtime's,
# which sees the run's folder, the smoke helpers and the session bus. Started from this
# shell (not a subshell), so that --die-with-parent ends it with the script.
tool() {
    if [ "${FROM[$1]}" = host ]; then T=("$1"); return; fi
    T=(env HOME="$W/home" flatpak run --die-with-parent --no-a11y-bus --filesystem="$W" --filesystem="$ROOT/tests/smoke:ro" --socket=session-bus --command="$1" "$RT_REF")
}
# gd ARGS...: gdbus on the session bus.
gd() { tool gdbus; "${T[@]}" "$@"; }

echo "== $(flatpak --version 2> /dev/null || echo "no flatpak"); dbus-daemon, python3 and gdbus from: ${FROM[dbus-daemon]}, ${FROM[python3]}, ${FROM[gdbus]} (the runtime: $RT_REF)"
if [ -z "${RUSTYTSC:-}" ]; then
    flatpak info "$APP_ID" | grep -E "^ *(Ref|Version|Commit|Subject|Installation|Runtime):" | sed 's/^ */   /'
    echo "   its session bus rules: $(flatpak info --show-permissions "$APP_ID" | sed -n '/^\[Session Bus Policy\]/,/^\[/p' | grep '=' | tr '\n' ' ')"
else
    echo "   $RUSTYTSC, $("$RUSTYTSC" --version 2> /dev/null), behind xdg-dbus-proxy $(xdg-dbus-proxy --version 2> /dev/null | grep -o '[0-9.]*$')"
fi

# The bus: headless-env's (the debug build), or one of the run's own with no services to
# start (no portals, no flatpak session helper: GTK and flatpak do without).
if [ -z "${RT_HEADLESS_DIR:-}" ]; then
    cat > "$W/bus.conf" <<EOF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path=$W/bus</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF
    tool dbus-daemon
    "${T[@]}" --config-file="$W/bus.conf" --nofork --nopidfile > "$W/bus.log" 2>&1 &
    BUS=$!
    for _ in $(seq 50); do [ -S "$W/bus" ] && break; sleep 0.2; done
    [ -S "$W/bus" ] || { echo "the bus didn't start:"; cat "$W/bus.log"; exit 2; }
    export DBUS_SESSION_BUS_ADDRESS=unix:path=$W/bus
fi

# The display: headless-env's sway, else Xvfb, else a sway of the run's own.
BACKEND=wayland
DISPLAY_ARGS=()
if [ -n "${RT_HEADLESS_DIR:-}" ]; then
    echo "   the display: headless-env's sway ($WAYLAND_DISPLAY)"
elif command -v Xvfb > /dev/null; then
    Xvfb -displayfd 3 -screen 0 1600x1000x24 -nolisten tcp 3> "$W/xvfb.display" > "$W/xvfb.log" 2>&1 &
    XVFB=$!
    for _ in $(seq 50); do [ -s "$W/xvfb.display" ] && break; sleep 0.2; done
    [ -s "$W/xvfb.display" ] || { echo "Xvfb didn't start:"; cat "$W/xvfb.log"; exit 2; }
    export DISPLAY=:$(head -n 1 "$W/xvfb.display")
    BACKEND=x11
    # Xvfb has no GPU: GTK draws with cairo (neither the icon's pixels nor the bus care).
    DISPLAY_ARGS=(--socket=x11 --env=GSK_RENDERER=cairo)
    echo "   the display: Xvfb $DISPLAY ($(command -v Xvfb))"
elif command -v sway > /dev/null; then
    SWAY=1
    smoke_start_sway < /dev/null || { echo "sway didn't start"; exit 2; }
    echo "   the display: a headless sway ($WAYLAND_DISPLAY)"
else
    cannot "no display: neither Xvfb nor sway"
fi

# The stand-in notification area, which also reads each icon back and logs every
# well-known name on the bus.
WATCH_ARGS=(--probe --names)
[ "${FLATPAK_SMOKE_BREAK:-}" = refuse ] && WATCH_ARGS+=(--refuse)
tool python3
"${T[@]}" "$ROOT/tests/smoke/fake-sni-watcher.py" "${WATCH_ARGS[@]}" > "$W/watcher.log" 2>&1 &
WATCH=$!
for _ in $(seq 50); do grep -q "watcher ready" "$W/watcher.log" && break; sleep 0.2; done
grep -q "watcher ready" "$W/watcher.log" || { echo "the stand-in notification area didn't start:"; cat "$W/watcher.log"; exit 2; }

# The app: the dialog first, minimizing to the notification area. Its bus proxy's log
# (every call, and each one it refuses) goes to $PROXY_LOG.
TOML='start = "dialog"\nminimize_to_tray = true\n'
if [ -z "${RUSTYTSC:-}" ]; then
    CONF=$W/home/.var/app/$APP_ID/config/rustytsc
    mkdir -p "$CONF"; printf '%b' "$TOML" > "$CONF/app.toml"
    PROXY_LOG=$W/app.log
    # shellcheck disable=SC2086 # FLATPAK_RUN_ARGS: options, split as given
    HOME=$W/home setsid flatpak run --die-with-parent --log-session-bus "${DISPLAY_ARGS[@]}" --env=GDK_BACKEND=$BACKEND ${FLATPAK_RUN_ARGS:-} "$APP_ID" > "$W/app.log" 2>&1 < /dev/null &
    APP=$!
else
    printf '%b' "$TOML" > "$W/config/rustytsc/app.toml"
    # As flatpak gives it (flatpak-run-dbus.c): the app's own names, the portals, and the
    # manifest's --talk-name list.
    rules=(--filter --log "--own=$APP_ID" "--own=$APP_ID.*" "--own=org.mpris.MediaPlayer2.$APP_ID.*"
        "--talk=org.freedesktop.portal.*" "--call=org.freedesktop.portal.*=*" "--broadcast=org.freedesktop.portal.*=@/org/freedesktop/portal/*")
    for n in $(sed -n 's/^ *- *--talk-name=//p' "$MANIFEST"); do rules+=("--talk=$n"); done
    for n in $(sed -n 's/^ *- *--own-name=//p' "$MANIFEST"); do rules+=("--own=$n"); done
    echo "   the bus rules: ${rules[*]}"
    PROXY_LOG=$W/proxy.log
    xdg-dbus-proxy "$DBUS_SESSION_BUS_ADDRESS" "$W/proxy-bus" "${rules[@]}" > "$PROXY_LOG" 2>&1 &
    PROXY=$!
    for _ in $(seq 50); do [ -S "$W/proxy-bus" ] && break; sleep 0.1; done
    DBUS_SESSION_BUS_ADDRESS=unix:path=$W/proxy-bus XDG_CONFIG_HOME=$W/config GDK_BACKEND=$BACKEND \
        setsid "$RUSTYTSC" > "$W/app.log" 2>&1 < /dev/null &
    APP=$!
fi

# The dialog's actions, once it is up (as the single rustytsc, on the run's own bus).
OBJ=/io/github/hlalumiere/rustytsc
path=
for _ in $(seq 30); do
    for n in 1 2 3; do
        acts=$(gd call --session --dest "$APP_ID" --object-path "$OBJ/window/$n" --method org.gtk.Actions.List 2> /dev/null)
        [[ "$acts" == *"'minimize-to-tray'"* ]] && { path=$OBJ/window/$n; break 2; }
    done
    kill -0 "$APP" 2> /dev/null || break
    sleep 1
done

# dump: what a failed run needs, in CI's log too.
dump() {
    echo "== the stand-in notification area (watcher.log):"; sed 's/^/   /' "$W/watcher.log"
    echo "== the app's own lines (app.log, without the bus proxy's):"
    grep -av -E "^(C|B)[0-9]+: |^\*(SKIPPED|HIDDEN|REWRITTEN|DENIED)|^Filtering message" "$W/app.log" | grep -v '^$' | tail -n 40 | sed 's/^/   /'
    echo "== the bus proxy's names asked for and refused ($PROXY_LOG):"
    grep -a -E "RequestName|ReleaseName|^Filtering message|^\*DENIED" "$PROXY_LOG" | sort | uniq -c | sed 's/^/   /'
    echo "== the bus's names now:"; gd call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.ListNames 2>&1 | sed 's/^/   /'
}

if [ -z "$path" ]; then
    fail "R13: the app's dialog didn't come up on the bus ($([ -n "${RUSTYTSC:-}" ] && echo "$RUSTYTSC" || echo "flatpak run $APP_ID"), $BACKEND)"
    dump
else
    # As the dialog's minimize button does.
    gd call --session --dest "$APP_ID" --object-path "$path" --method org.gtk.Actions.Activate minimize-to-tray '@av []' '@a{sv} {}' > /dev/null
    for _ in $(seq 50); do
        grep -qE "^(registered|refused) " "$W/watcher.log" || grep -aqE "tray: (the notification area didn't take|.* hidden in the notification area)" "$W/app.log" && break
        sleep 0.2
    done
    # The icon read back, and any name taken meanwhile.
    for _ in $(seq 15); do grep -q "^item " "$W/watcher.log" && break; grep -q "^registered " "$W/watcher.log" || break; sleep 0.2; done
    sleep 1
    NAME=$(sed -n 's/^registered //p' "$W/watcher.log" | head -n 1)
    # What the notification area and the app said of icons, on one line.
    icons() { grep -E "^(registered|refused|gone|item) " "$W/watcher.log" | tr '\n' ';'; }
    tray() { grep -a "^tray:" "$W/app.log" | tr '\n' ';'; }
    # 1. By a unique name.
    others=$(sed -n 's/^registered //p' "$W/watcher.log" | grep -v '^:' | tr '\n' ' ')
    if [ -z "$NAME" ]; then
        fail "R13: no icon registered (the notification area: [$(icons)], the app: [$(tray)])"
    elif [ -n "$others" ]; then
        fail "R13: the icon registered by a well-known name: $others"
    else
        pass "R13: the icon registers by its connection's unique name ($NAME)"
    fi
    # 2. The notification area sees it.
    listed=$(gd call --session --dest org.kde.StatusNotifierWatcher --object-path /StatusNotifierWatcher --method org.freedesktop.DBus.Properties.Get org.kde.StatusNotifierWatcher RegisteredStatusNotifierItems 2>&1)
    answer=$(grep -m 1 "^item $NAME " "$W/watcher.log")
    if [ -n "$NAME" ] && [[ "$listed" == *"'$NAME'"* ]] && [[ "$answer" == *"answers: id rustytsc"*", icon 64x64" ]] \
        && grep -aq "tray: rustytsc - Remote Desktop Connection hidden in the notification area" "$W/app.log"; then
        pass "R13: the notification area sees it: listed, read back over the bus (${answer#*answers: }), the dialog hidden there"
    else
        fail "R13: the notification area: listed [$listed], read back [${answer:-nothing}], the dialog hidden: $(grep -ac "hidden in the notification area" "$W/app.log")"
    fi
    # 3. No well-known name asked for (the proxy logs each own it refuses: "Filtering
    # message due to arg0 NAME, policy: 0 (required 3)") or owned. The app's own
    # RequestName (its application id) shows the log works.
    refused=$(grep -a "^Filtering message due to arg0 .*(required 3)" "$PROXY_LOG" | sed 's/^Filtering message due to arg0 //; s/,.*//' | sort -u | tr '\n' ' ')
    owned=$(sed -n 's/^owner \(org\.kde\.StatusNotifierItem-[^ ]*\) .*/\1/p' "$W/watcher.log" | sort -u | tr '\n' ' ')
    if ! grep -aq "RequestName" "$PROXY_LOG"; then
        fail "R13: the bus proxy logged no RequestName, not even the app's own: no proof it refused nothing ($PROXY_LOG)"
    elif [ -n "$refused" ] || [ -n "$owned" ]; then
        fail "R13: a well-known name: refused by the bus proxy [$refused], owned on the bus [$owned]"
    else
        pass "R13: no well-known name tried: the bus proxy refused none, and no org.kde.StatusNotifierItem-* had an owner"
    fi
    # 4. Clicked, it brings the dialog back and goes.
    if [ -n "$NAME" ]; then
        gd call --session --dest "$NAME" --object-path /StatusNotifierItem --method org.kde.StatusNotifierItem.Activate 0 0 > /dev/null 2>&1
        for _ in $(seq 25); do grep -q "^gone $NAME$" "$W/watcher.log" && grep -aq "tray: windows shown again" "$W/app.log" && break; sleep 0.2; done
    fi
    if [ -n "$NAME" ] && grep -q "^gone $NAME$" "$W/watcher.log" && grep -aq "tray: windows shown again" "$W/app.log"; then
        pass "R13: clicking the icon brings the dialog back, and the icon goes"
    else
        fail "R13: the icon clicked: the app [$(tray)], the notification area [$(icons)]"
    fi
    [ $FAILED = 0 ] || dump
fi

kill "$WATCHDOG" 2> /dev/null
summary() {
    if [ $FAILED = 0 ]; then
        [ $SKIPPED = 0 ] && echo "all passed (logs in $W)" || echo "all passed, some skipped (logs in $W)"
    else
        echo "some failed (logs in $W)"
    fi
}
if [ "$KEEP" = --keep ] && [ -n "${RT_HEADLESS_DIR:-}" ]; then
    # Left running on purpose: headless-env keeps its bus and sway until Ctrl+C.
    trap - EXIT
    echo "left running: the app and the stand-in, logs in $W"
    summary
    exit $FAILED
elif [ "$KEEP" = --keep ]; then
    echo "left running until Ctrl+C: DBUS_SESSION_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS, logs in $W"
    summary
    trap 'stop; exit $FAILED' INT TERM HUP
    # (A background sleep ignores Ctrl+C here: the trap ends it.)
    sleep infinity &
    KEPT=$!
    wait "$KEPT"
fi
stop
summary
exit $FAILED
