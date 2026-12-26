#!/usr/bin/env bash
# Compare a session in its own window with the same session shown in a tab of the
# manager (drawn from GPU buffers the two share, or copied through shared memory:
# RUSTYTSC_TAB_SHARE=0), on the same desktop,
# one after the other.
#
#   scripts/compare-tab.sh FILE.rdp
#
# Uses the release builds (scripts/cargo.sh build --release -p rustytsc -p rustytsc-session).
# 1. rustytsc-session FILE --debug=stats: its own window.
# 2. rustytsc --manager with FILE imported into local/compare/directory-data; the session it
#    starts gets --debug=stats (through a wrapper) and the tab logs RUSTYTSC_TAB_STATS.
# Each run's log goes to local/compare/ (not committed) with `perf:` lines every 5 s and
# the CPU time of each process; a summary of both is printed at the end. Do the same
# things in both runs, and keep the window and the tab about the same size.
set -u
cd "$(dirname "$0")/.."
file=${1:?usage: scripts/compare-tab.sh FILE.rdp}
rel=$HOME/.cache/rustytsc/target/release
session=$rel/rustytsc-session
launcher=$rel/rustytsc
for b in "$session" "$launcher"; do
    [ -x "$b" ] || { echo "no release build at $b (scripts/cargo.sh build --release -p rustytsc -p rustytsc-session)"; exit 1; }
done
out=local/compare
mkdir -p "$out"
stamp=$(date +%Y-%m-%d_%H%M%S)

# CPU time of `pid` and its children, added to $2 every 2 s while it runs (the summary
# takes each process's highest: a child's time is gone once it has exited).
sample_cpu() {
    local pid=$1 dest=$2 tick
    tick=$(getconf CLK_TCK)
    while kill -0 "$pid" 2>/dev/null; do
        {
            for p in "$pid" $(pgrep -P "$pid"); do
                [ -r "/proc/$p/stat" ] || continue
                # Fields 14 and 15 (user and system time), after the name in parentheses.
                read -r _ comm rest <"/proc/$p/stat" || continue
                set -- ${rest#*) }
                echo "cpu: $comm pid $p $(( (${12} + ${13}) * 1000 / tick )) ms"
            done
        } >>"$dest"
        sleep 2
    done
}

say_workload() {
    echo "Do this, about the same in both runs (2 minutes in all):"
    echo "  1. Play a video in the remote browser, full screen in the remote, for 60 s."
    echo "  2. Drag a remote window around in circles for 20 s."
    echo "  3. Scroll a long web page up and down for 20 s."
    echo "  4. Leave it idle for 20 s."
}

# 1. Its own window.
log1="$out/$stamp-window.log"
echo "=== 1/2: the session in its own window ==="
say_workload
echo "Then close the window."
read -rp "Enter to connect: " _
start=$(date +%s)
"$session" "$file" --trust-file --debug=stats >"$log1" 2>&1 &
pid=$!
: >"$log1.cpu"
sample_cpu "$pid" "$log1.cpu" &
wait "$pid"
echo "Session ended (exit $?)."
echo "wall: $(( $(date +%s) - start )) s" >>"$log1"
sleep 2
cat "$log1.cpu" >>"$log1" 2>/dev/null && rm -f "$log1.cpu"
read -rp "How did it feel? One line, kept in the log (Enter to skip): " note
[ -n "$note" ] && echo "note: $note" >>"$log1"

# 2. In a tab of the manager.
log2="$out/$stamp-tab.log"
# One directory for these comparisons, kept between runs (its key stays in the keyring
# under one entry); the file is imported the first time only.
data="$out/directory-data"
mkdir -p "$data"
wrapper="$out/session-with-stats.sh"
printf '#!/bin/sh\nexec %q --debug=stats "$@"\n' "$session" >"$wrapper"
chmod +x "$wrapper"
: >"$log2"
if [ ! -f "$data/rustytsc/connections.rtd" ]; then
    XDG_DATA_HOME=$PWD/$data "$launcher" --new-instance --import="$file" >>"$log2" 2>&1 </dev/null || { echo "import failed: see $log2"; exit 1; }
fi
echo
echo "=== 2/2: the same session in a tab of the manager ==="
echo "Double-click the connection in the manager's tree; it opens in a tab. Make the manager"
echo "about the size the window had."
say_workload
echo "Then close the tab and the manager."
read -rp "Enter to start the manager: " _
start=$(date +%s)
XDG_DATA_HOME=$PWD/$data RUSTYTSC_TAB_STATS=1 "$launcher" --new-instance --session-binary="$PWD/$wrapper" --session-output=inherit --manager >>"$log2" 2>&1 &
pid=$!
: >"$log2.cpu"
sample_cpu "$pid" "$log2.cpu" &
wait "$pid"
echo "Manager closed (exit $?)."
echo "wall: $(( $(date +%s) - start )) s" >>"$log2"
sleep 2
cat "$log2.cpu" >>"$log2" 2>/dev/null && rm -f "$log2.cpu"
read -rp "How did it feel? One line, kept in the log (Enter to skip): " note
[ -n "$note" ] && echo "note: $note" >>"$log2"

echo
python3 scripts/compare-tab-summary.py "$log1" "$log2"
echo
echo "Logs: $log1 and $log2. Tell Claude the comparison is done."
