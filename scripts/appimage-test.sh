#!/usr/bin/env bash
# Tries the AppImage on a clean system of another distribution: with only a compositor and
# the graphics drivers installed, both programs start, the app draws its window, a session
# outlives the app that started it, and the menu entry comes and goes. It says that H.264 is
# off while the system has no FFmpeg, and decodes a picture with the one installed then; and
# SPICE likewise, with the system's spice-client-glib.
#
#   scripts/appimage-test.sh FILE.AppImage
#
# In a container only (CI's appimage-run job, or APPIMAGE_TEST_CONTAINER=1), as root: it
# installs packages. The container needs /dev/fuse and the right to mount.
set -euo pipefail
[ "$(id -u)" = 0 ] && [ -n "${GITHUB_ACTIONS:-}${APPIMAGE_TEST_CONTAINER:-}" ] \
    || { echo "appimage-test: installs packages: only as root in a container (APPIMAGE_TEST_CONTAINER=1)" >&2; exit 2; }
file="$(readlink -f "${1:?the AppImage}")"
fail() { echo "FAILED: $*" >&2; tail -n 30 "$W"/*.log >&2 || true; exit 1; }
ok() { echo "ok: $*"; }

. /etc/os-release
echo "==> $PRETTY_NAME: installing a compositor"
case "$ID" in
    ubuntu|debian)
        export DEBIAN_FRONTEND=noninteractive
        apt-get update -q >/dev/null
        apt-get install -y -q --no-install-recommends sway libgl1-mesa-dri libegl1 libgles2 fonts-dejavu-core dbus-daemon procps fuse3 python3 >/dev/null ;;
    fedora) dnf install -y -q --setopt=install_weak_deps=False sway mesa-libEGL mesa-libGLES mesa-dri-drivers dejavu-sans-fonts dbus-daemon procps-ng fuse3 python3 >/dev/null ;;
    arch) pacman -Syu --noconfirm --needed sway mesa ttf-dejavu dbus procps-ng fuse3 python >/dev/null ;;
    opensuse*) zypper -n -q install --no-recommends sway Mesa-dri Mesa-libEGL1 Mesa-libGLESv2-2 dejavu-fonts dbus-1-daemon procps fuse3 python3 gawk >/dev/null ;;
    *) echo "no packages known for $ID" >&2; exit 2 ;;
esac

W="$(mktemp -d)"
export HOME="$W/home" XDG_RUNTIME_DIR="$W/run" XDG_DATA_HOME="$W/data" XDG_CONFIG_HOME="$W/config" XDG_STATE_HOME="$W/state" XDG_CACHE_HOME="$W/cache"
mkdir -p "$HOME"
mkdir -m700 "$XDG_RUNTIME_DIR"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus" WAYLAND_DISPLAY=wayland-1 LIBGL_ALWAYS_SOFTWARE=1

started=()
stop() { [ ${#started[@]} = 0 ] || kill "${started[@]}" 2>/dev/null || true; }
trap stop EXIT
dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --nofork >"$W/bus.log" 2>&1 &
started+=($!)
printf '%s\n' 'output HEADLESS-1 mode 1280x800' 'xwayland disable' >"$W/sway.conf"
# (A copy: Fedora's and Arch's sway may raise its priority, a right that containers don't
# have, and a program marked with it doesn't start there at all. A copy isn't marked.)
cp "$(command -v sway)" "$W/sway"
env -u WAYLAND_DISPLAY WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 "$W/sway" --unsupported-gpu -c "$W/sway.conf" >"$W/sway.log" 2>&1 &
started+=($!)
# until SECONDS COMMAND...
until_() { local i n=$(($1 * 10)); shift; for ((i = 0; i < n; i++)); do "$@" && return; sleep 0.1; done; return 1; }
until_ 10 test -S "$XDG_RUNTIME_DIR/wayland-1" || fail "no compositor"
swaysock() { SWAYSOCK="$(find "$XDG_RUNTIME_DIR" -name 'sway-ipc.*' | head -1)"; [ -n "$SWAYSOCK" ]; }
until_ 5 swaysock || fail "no sway socket"
export SWAYSOCK

version="$("$file" --version)" || fail "it doesn't start"
[[ "$version" == "rustytsc "* ]] || fail "--version said '$version'"
# Without FUSE it is unpacked, once, and started from there. (Not with
# --appimage-extract-and-run: each start's end deletes the folder all of them share.)
(cd "$W" && "$file" --appimage-extract >/dev/null)
[ "$("$W/squashfs-root/AppRun" --version)" = "$version" ] || fail "it doesn't start unpacked"
ok "$version, mounted and unpacked"

# A computer that takes the connection and says nothing: the session stays, connecting.
python3 -c '
import socket, sys
s = socket.create_server(("127.0.0.1", 0))
print(s.getsockname()[1], file=open(sys.argv[1], "w"), flush=True)
kept = []
while True: kept.append(s.accept())' "$W/port" &
started+=($!)
until_ 10 test -s "$W/port" || fail "no computer to connect to"
"$file" "/v:127.0.0.1:$(cat "$W/port")" >"$W/app.log" 2>&1 &
app=$!
started+=("$app")
# children PID: its children, and theirs.
children() { local c; for c in $(pgrep -P "$1"); do echo "$c"; children "$c"; done; }
find_session() {
    local c
    for c in $(children "$app"); do
        case "$(readlink "/proc/$c/exe")" in */usr/bin/rustytsc-session) session=$c; return ;; esac
    done
    return 1
}
until_ 20 find_session || fail "no session started"
started+=("$session")
at="$(readlink "/proc/$session/exe")"
at="${at%/usr/bin/rustytsc-session}"
until_ 10 grep -q "session 1: connecting" "$W/app.log" || fail "the session doesn't connect"
ok "the app started a session, from $at"
has() { swaymsg -t get_tree | grep -q "\"app_id\": \"io.github.hlalumiere.rustytsc"; }
# (Connecting shows none of the app's. A second start hands over to the running one.)
"$file" >>"$W/app.log" 2>&1 || fail "a second start failed"
until_ 10 has || fail "no window"
ok "there is a window, of a second start"
if grep -E 'GLib-GIO-ERROR|Settings schema|undefined symbol|cannot open shared object|no icons' "$W/app.log" "$XDG_STATE_HOME"/rustytsc/logs/*.log; then fail "something of the bundle's is missing"; fi

kill "$app"
gone() { ! kill -0 "$app" 2>/dev/null; }
until_ 5 gone || fail "the app didn't end"
sleep 2
kill -0 "$session" 2>/dev/null || fail "the session ended with the app"
[ -x "$at/usr/bin/rustytsc-session" ] || fail "the session's files went with the app"
kill "$session"
unmounted() { [ ! -d "$at" ]; }
until_ 10 unmounted || fail "$at is still mounted after the last session"
ok "the session outlived the app, and the mount went with the session"

# H.264, which the AppImage has none of (scripts/appimage.sh).
h264() { "$W/squashfs-root/usr/bin/rustytsc-session" --capabilities 2>>"$W/app.log" | grep '^capability h264:'; }
if ! ldconfig -p | grep -q 'libavcodec\.so'; then
    [[ "$(h264)" == *": no "* ]] || fail "without FFmpeg: $(h264)"
    ok "without FFmpeg: $(h264)"
fi
case "$ID" in
    ubuntu|debian) apt-get install -y -q --no-install-recommends ffmpeg >/dev/null ;;
    # (Fedora's own decodes by OpenH264, from Cisco's repository, which Fedora has on.)
    fedora) dnf install -y -q --setopt=install_weak_deps=False libavcodec-free openh264 >/dev/null ;;
    arch) pacman -S --noconfirm --needed ffmpeg >/dev/null ;;
    opensuse*) zypper -n -q install --no-recommends 'libavcodec.so.62()(64bit)' libopenh264-8 >/dev/null ;;
esac
[[ "$(h264)" == *": yes "* ]] || fail "with the system's FFmpeg: $(h264)"
ok "with $(ldconfig -p | sed -n 's/^\s*\(libavcodec\.so\.[0-9]*\) .*/\1/p' | sort -u | paste -sd' '): $(h264)"

# SPICE's library, the system's too: it brings its own OpenSSL, GStreamer and the rest into
# the session, beside the ones there.
can() { "$W/squashfs-root/usr/bin/rustytsc-session" --capabilities 2>>"$W/app.log" | grep "^capability $1:"; }
if ! ldconfig -p | grep -q 'libspice-client-glib-2\.0\.so'; then
    [[ "$(can spice)" == *": no "* ]] || fail "without spice-client-glib: $(can spice)"
    ok "without spice-client-glib: $(can spice)"
fi
case "$ID" in
    ubuntu|debian) apt-get install -y -q --no-install-recommends libspice-client-glib-2.0-8 >/dev/null ;;
    fedora) dnf install -y -q --setopt=install_weak_deps=False spice-glib >/dev/null ;;
    arch) pacman -S --noconfirm --needed spice-gtk >/dev/null ;;
    opensuse*) zypper -n -q install --no-recommends libspice-client-glib-2_0-8 >/dev/null ;;
esac
[[ "$(can spice)" == *": yes "* ]] || fail "with the system's spice-client-glib: $(can spice)"
ok "with the system's: $(can spice)"

"$file" --add-to-menu
entry="$XDG_DATA_HOME/applications/io.github.hlalumiere.rustytsc.desktop"
grep -qxF "Exec=\"$file\" %u" "$entry" || { cat "$entry"; fail "the entry doesn't name $file"; }
[ -f "$XDG_DATA_HOME/icons/hicolor/scalable/apps/io.github.hlalumiere.rustytsc.svg" ] || fail "no icon"
"$file" --remove-from-menu
[ -z "$(find "$XDG_DATA_HOME" -name 'io.github.hlalumiere.rustytsc*')" ] || fail "something was left in $XDG_DATA_HOME"
ok "the menu entry came and went"
echo "==> $PRETTY_NAME: passed"
