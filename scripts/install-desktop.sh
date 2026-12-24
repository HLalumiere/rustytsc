#!/usr/bin/env bash
# Installs rustytsc's icon and desktop entry, so its windows show the rustytsc icon in
# the taskbar and window switcher instead of a generic one (on WSLg, the penguin), and the
# file types the entry opens (.rdp and .rustytsc), which desktops don't know by themselves.
#
#   sudo bash scripts/install-desktop.sh            # into /usr/local (needed on WSLg)
#   bash scripts/install-desktop.sh --user          # into ~/.local (desktops other than WSLg)
#   sudo bash scripts/install-desktop.sh --uninstall
#
# The entry runs `rustytsc %u` (the launcher: the connection dialog, or with a file or a
# vnc:// link, a
# connection at once), so `rustytsc` must be on PATH, with `rustytsc-session` next to it
# or on PATH too, for it to start anything (opening an .rdp file from a file manager).
#
# WSLg reads desktop entries only from /usr/share/applications and
# /usr/local/share/applications, and icons only from /usr/share/pixmaps, /usr/share/icons
# or an absolute path, so on WSL the entry names the 96x96 icon by its path (WSLg sends
# Windows at most 96 pixels). WSLg also lists the entry in the Windows Start menu, as
# "rustytsc Remote Desktop (<distro>)". If WSLg doesn't pick the icon up, restart WSL
# (`wsl --shutdown` in Windows).
set -euo pipefail

NAME=io.github.hlalumiere.rustytsc
here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
prefix=/usr/local
uninstall=0
for arg in "$@"; do
    case "$arg" in
        --user) prefix="$HOME/.local" ;;
        --prefix=*) prefix="${arg#--prefix=}" ;;
        --uninstall) uninstall=1 ;;
        -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done

apps="$prefix/share/applications"
icons="$prefix/share/icons/hicolor"
mime="$prefix/share/mime"

if [ "$uninstall" = 1 ]; then
    rm -fv "$apps/$NAME.desktop" "$icons/scalable/apps/$NAME.svg" "$mime/packages/$NAME.xml"
    rm -fv "$icons"/*/apps/"$NAME.png"
else
    for png in "$here"/data/icons/hicolor/*/apps/"$NAME.png"; do
        size="$(basename "$(dirname "$(dirname "$png")")")"
        install -Dm644 "$png" "$icons/$size/apps/$NAME.png"
    done
    install -Dm644 "$here/data/icons/$NAME.svg" "$icons/scalable/apps/$NAME.svg"
    install -Dm644 "$here/data/$NAME.mime.xml" "$mime/packages/$NAME.xml"
    mkdir -p "$apps"
    # WSLg's compositor (its socket under /mnt/wslg; sudo drops WAYLAND_DISPLAY, so the
    # folder tells) finds icons by path only.
    if [ -d /mnt/wslg ]; then
        sed "s|^Icon=.*|Icon=$icons/96x96/apps/$NAME.png|" "$here/data/$NAME.desktop" > "$apps/$NAME.desktop"
    else
        install -m644 "$here/data/$NAME.desktop" "$apps/$NAME.desktop"
    fi
    chmod 644 "$apps/$NAME.desktop"
    echo "installed $apps/$NAME.desktop, the icons under $icons and the file types under $mime"
fi

command -v update-mime-database >/dev/null && [ -d "$mime/packages" ] && update-mime-database "$mime" 2>/dev/null || true
command -v update-desktop-database >/dev/null && update-desktop-database -q "$apps" 2>/dev/null || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$icons" 2>/dev/null || true
