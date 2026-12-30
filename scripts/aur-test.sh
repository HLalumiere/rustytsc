#!/usr/bin/env bash
# Builds Arch's package as its users do and tries it: makepkg, as an ordinary user, from a
# recipe scripts/aur.sh wrote; then it is installed, both programs start, H.264 is decoded
# with Arch's FFmpeg and the app draws its window.
#
#   scripts/aur-test.sh [DIR]       # the recipe's folder (dist/aur)
#
# In an Arch container only (CI's aur job, or AUR_TEST_CONTAINER=1), as root: it installs
# packages, today's.
set -euo pipefail
[ "$(id -u)" = 0 ] && [ -f /etc/arch-release ] && [ -n "${GITHUB_ACTIONS:-}${AUR_TEST_CONTAINER:-}" ] \
    || { echo "aur-test: installs packages: only as root in an Arch container (AUR_TEST_CONTAINER=1)" >&2; exit 2; }
recipe="$(readlink -f "${1:-dist/aur}")"
[ -f "$recipe/PKGBUILD" ] || { echo "no recipe in $recipe: scripts/aur.sh writes one" >&2; exit 2; }
W="$(mktemp -d)"
chmod 755 "$W"
fail() { echo "FAILED: $*" >&2; tail -n 30 "$W"/*.log >&2 || true; exit 1; }
ok() { echo "ok: $*"; }

echo "==> Arch's packages: what the recipe says it needs, and a compositor"
needs() { sed -n "s/^\t$1 = //p" "$recipe/.SRCINFO"; }
pacman -Syu --noconfirm --needed base-devel namcap $(needs makedepends) $(needs depends) >"$W/pacman.log" 2>&1 || fail "pacman"
# (What it only suggests is there to be had.)
needs optdepends | cut -d: -f1 | while read -r p; do pacman -Sp "$p" >/dev/null 2>&1 || fail "it suggests $p, which Arch doesn't have"; done
ok "every package it names is there"

id aur-builder >/dev/null 2>&1 || useradd -m aur-builder
build="$W/build"
cp -r "$recipe" "$build"
chown -R aur-builder "$build"
as_builder() { su aur-builder -s /bin/bash -c "cd '$build' && $1"; }
as_builder "makepkg --printsrcinfo" >"$W/srcinfo"
diff "$W/srcinfo" "$recipe/.SRCINFO" || fail ".SRCINFO isn't what makepkg writes"
ok ".SRCINFO is makepkg's own"
echo "==> makepkg"
as_builder "makepkg --noconfirm --noprogressbar" >"$W/makepkg.log" 2>&1 || fail "makepkg"
package="$(as_builder "makepkg --packagelist")"
grep -E '^test result: .* [1-9][0-9]* passed' "$W/makepkg.log" || fail "no test ran"
ok "$(basename "$package") is built"
said="$(namcap "$recipe/PKGBUILD" "$package" | grep ' [EW]: ' || true)"
# Not our own FreeRDP, which is in the package, nor libsecret, loaded by name.
said="$(grep -vE "'lib(freerdp|winpr)[-a-z]*3\.so|\('libsecret'\)" <<<"$said" || true)"
[ -z "$said" ] || { echo "$said"; ! grep -q ' E: ' <<<"$said" || fail "namcap found an error"; }

grep -qF "contains reference to \$srcdir" "$W/makepkg.log" && fail "the package names the folder it was built in"
pacman -U --noconfirm "$package" >"$W/install.log" 2>&1 || fail "it doesn't install"
version="$(rustytsc --version)" || fail "it doesn't start"
rustytsc-session --version || fail "the session doesn't start"
ok "$version is installed"

pacman -S --noconfirm --needed sway mesa ttf-dejavu dbus >"$W/pacman.log" 2>&1 || fail "pacman (sway)"
export HOME="$W/home" XDG_RUNTIME_DIR="$W/run" WAYLAND_DISPLAY=wayland-1 LIBGL_ALWAYS_SOFTWARE=1
unset XDG_DATA_HOME XDG_CONFIG_HOME XDG_STATE_HOME XDG_CACHE_HOME
mkdir -p "$HOME"
mkdir -m700 "$XDG_RUNTIME_DIR"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
started=()
stop() { [ ${#started[@]} = 0 ] || kill "${started[@]}" 2>/dev/null || true; }
trap stop EXIT
until_() { local i n=$(($1 * 10)); shift; for ((i = 0; i < n; i++)); do "$@" && return; sleep 0.1; done; return 1; }
dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --nofork >"$W/bus.log" 2>&1 &
started+=($!)
# (A copy: a container lacks the right Arch's sway is marked with, and refuses to start it.)
cp "$(command -v sway)" "$W/sway"
echo 'output HEADLESS-1 mode 1280x800' >"$W/sway.conf"
env -u WAYLAND_DISPLAY WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 "$W/sway" --unsupported-gpu -c "$W/sway.conf" >"$W/sway.log" 2>&1 &
started+=($!)
until_ 10 test -S "$XDG_RUNTIME_DIR/wayland-1" || fail "no compositor"
SWAYSOCK="$(find "$XDG_RUNTIME_DIR" -name 'sway-ipc.*' | head -1)"
export SWAYSOCK
rustytsc-session --capabilities >"$W/capabilities.log" 2>&1 || fail "--capabilities"
decodes="$(grep '^capability h264: yes' "$W/capabilities.log")" || fail "no H.264"
ok "$decodes"
# SPICE's library is a suggestion: what is said without it, and that Arch's works.
grep -q '^capability spice: no ' "$W/capabilities.log" || fail "SPICE without its library: $(grep '^capability spice' "$W/capabilities.log")"
pacman -S --noconfirm --needed spice-gtk >"$W/pacman.log" 2>&1 || fail "pacman (spice-gtk)"
rustytsc-session --capabilities 2>&1 | grep '^capability spice: yes' || fail "SPICE with Arch's library"
rustytsc >"$W/app.log" 2>&1 &
started+=($!)
has() { swaymsg -t get_tree | grep -q '"app_id": "io.github.hlalumiere.rustytsc"'; }
until_ 20 has || fail "no window"
ok "there is a window"
echo "==> passed"
