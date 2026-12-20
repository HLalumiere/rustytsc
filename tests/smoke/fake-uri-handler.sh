#!/bin/sh
# A browser stand-in for the smoke tests (scripts/launcher-smoke.sh, U11): the links the
# app opens are written down instead of opened.
#
#   fake-uri-handler.sh install DIR
#       DIR/config and DIR/data are a case's XDG_CONFIG_HOME and XDG_DATA_HOME. It writes
#       DIR/data/applications/rt-smoke-browser.desktop, which runs this script for https
#       and http links, and DIR/config/mimeapps.list, which makes it their default: GIO's
#       path (gtk::UriLauncher where the bus has no portal; GTK 4.14 asks the portal when
#       there is one, and tests/smoke/fake-uri-portal.py stands in for that), so no real
#       browser opens there either. On WSL, where the app first runs Windows'
#       rundll32.exe url.dll,FileProtocolHandler URI (crates/launcher/src/share.rs,
#       open_uri), it also writes DIR/bin/rundll32.exe, a stand-in for it: DIR/bin must
#       come first in the app's PATH, and no Windows folder after it, or a real browser
#       opens. The links land in DIR/uris.
#   fake-uri-handler.sh record FILE VIA ARGS...
#       what the .desktop file and the stand-in run: appends one line to FILE,
#       "VIA<TAB>PPID<TAB>ARGS..." (VIA: gio or rundll32; the arguments tab-separated,
#       the link last). For rundll32, PPID is the process that ran it (the stand-in
#       execs this script); GIO starts its handlers detached, so there it says nothing.
set -u
case "${1:-}" in
install)
    d=${2:?install DIR}
    self=$(cd "$(dirname "$0")" && pwd)/$(basename "$0")
    # The Exec line's quoting can't carry these.
    case "$d$self" in *[\"\`\$\\]*) echo "fake-uri-handler: can't use a path with \" \` \$ or \\: $d $self" >&2; exit 2 ;; esac
    mkdir -p "$d/config" "$d/data/applications" "$d/bin" || exit 2
    : > "$d/uris"
    cat > "$d/data/applications/rt-smoke-browser.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=rustytsc smoke browser
Exec=sh "$self" record "$d/uris" gio %u
NoDisplay=true
MimeType=x-scheme-handler/https;x-scheme-handler/http;
EOF
    cat > "$d/config/mimeapps.list" <<EOF
[Default Applications]
x-scheme-handler/https=rt-smoke-browser.desktop
x-scheme-handler/http=rt-smoke-browser.desktop
EOF
    # As promptproto::is_wsl tells WSL.
    if [ -n "${WSL_DISTRO_NAME:-}" ] || grep -qi microsoft /proc/sys/kernel/osrelease 2> /dev/null; then
        printf '#!/bin/sh\nexec sh "%s" record "%s" rundll32 "$@"\n' "$self" "$d/uris" > "$d/bin/rundll32.exe"
        chmod +x "$d/bin/rundll32.exe"
    fi
    ;;
record)
    f=${2:?record FILE VIA ARGS...}
    via=${3:?record FILE VIA ARGS...}
    shift 3
    { printf '%s\t%s' "$via" "$PPID"; printf '\t%s' "$@"; printf '\n'; } >> "$f"
    ;;
*)
    echo "usage: fake-uri-handler.sh install DIR | record FILE VIA ARGS..." >&2
    exit 2
    ;;
esac
