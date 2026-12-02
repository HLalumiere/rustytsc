#!/usr/bin/env bash
# Compare reliable UDP with TCP only on the same desktop, one session after the other.
#
#   scripts/compare-transport.sh FILE.rdp [rustytsc-session switches, e.g. /w:1600 /h:900]
#
# Runs the release build twice with RUSTYTSC_DEBUG=stats: first as usual (TCP + UDP when the
# server offers it), then with --tcp-only. Each session's log, with the overlay's figures
# every 5 s while the overlay is open, goes to local/compare/ (not committed). The
# connection file is applied as written (--trust-file): use one you made yourself.
set -u
cd "$(dirname "$0")/.."
file=${1:?usage: scripts/compare-transport.sh FILE.rdp [switches]}
shift
bin=${RUSTYTSC_BIN:-$HOME/.cache/rustytsc/target/release/rustytsc-session}
[ -x "$bin" ] || { echo "no release build at $bin (scripts/cargo.sh build --release -p rustytsc-session)"; exit 1; }
out=local/compare
mkdir -p "$out"
stamp=$(date +%Y-%m-%d_%H%M%S)

for mode in udp tcp; do
    log="$out/$stamp-$mode.log"
    echo
    if [ "$mode" = udp ]; then
        echo "=== 1/2: TCP + reliable UDP ==="
        extra=()
    else
        echo "=== 2/2: TCP only ==="
        extra=(--tcp-only)
    fi
    echo "Open the overlay (Ctrl+Alt+F12), check its Transport line, then do the same things in"
    echo "both sessions: about a minute of fullscreen video, dragging windows around, typing."
    echo "Close the window when done."
    read -rp "Enter to connect: " _
    RUSTYTSC_DEBUG=stats "$bin" "$file" --trust-file "$@" "${extra[@]}" >"$log" 2>&1
    echo "Session ended (exit $?)."
    read -rp "How did it feel? One line, kept in the log (Enter to skip): " note
    [ -n "$note" ] && echo "note: $note" >>"$log"
done
echo
echo "Logs: $out/$stamp-udp.log and $out/$stamp-tcp.log. Tell Claude the comparison is done."
