#!/usr/bin/env bash
# Profile one release session through a few everyday scenarios, one after the other.
#
#   scripts/profile-session.sh FILE.rdp [rustytsc-session switches, e.g. /w:1600 /h:900]
#
# Starts the release build on the file (applied as written, --trust-file: use one you made
# yourself), waits for the sign-in, then for each scenario asks you to start it, and
# records 15 s: CPU per thread (from /proc) and a perf profile (user space, all threads).
# Results go to local/profile/<stamp>/ (not committed): one report per scenario and the
# session's log. PERF= picks the perf binary.
set -u
cd "$(dirname "$0")/.."
file=${1:?usage: scripts/profile-session.sh FILE.rdp [switches]}
shift
bin=${RUSTYTSC_BIN:-$HOME/.cache/rustytsc/target/release/rustytsc-session}
perf=${PERF:-$(ls /usr/lib/linux-tools/*/perf 2>/dev/null | tail -1)}
[ -x "$bin" ] || { echo "no release build at $bin (scripts/cargo.sh build --release -p rustytsc-session)"; exit 1; }
[ -x "$perf" ] || { echo "no perf (sudo apt-get install linux-tools-generic, or set PERF=)"; exit 1; }
out=local/profile/$(date +%Y-%m-%d_%H%M%S)
mkdir -p "$out"
secs=15
hz=$(getconf CLK_TCK)

scenarios=(
    "idle|Leave the desktop alone: nothing moving, no overlay, pointer outside the window."
    "typing|Type continuously in Notepad (hold a key down if you like)."
    "drag|Drag a remote window around continuously, in circles."
    "video|Play a YouTube video fullscreen inside the remote desktop."
    "scroll|Scroll a long web page or document up and down continuously."
)

# utime+stime ticks of every thread: "tid comm ticks" per line.
ticks() {
    for t in /proc/"$1"/task/*; do
        [ -r "$t/stat" ] || continue
        # comm may contain spaces: take the fields after the last ')'.
        local s rest
        s=$(cat "$t/stat" 2>/dev/null) || continue
        rest=${s##*) }
        set -- $rest
        printf "%s %s %s\n" "${t##*/}" "$(cat "$t/comm")" "$((${12} + ${13}))"
    done
}

echo "Results: $out"
RUSTYTSC_DEBUG=stats "$bin" "$file" --trust-file "$@" >"$out/session.log" 2>&1 &
pid=$!
echo "Sign in when asked (the session's own prompts)."
until grep -q "signed in to the remote computer" "$out/session.log" 2>/dev/null; do
    kill -0 "$pid" 2>/dev/null || { echo "The session ended before signing in; see $out/session.log"; exit 1; }
    sleep 0.5
done
sleep 2
echo
echo "Signed in. For each scenario: set it up, press Enter, and keep it going for ${secs} s."

for s in "${scenarios[@]}"; do
    name=${s%%|*}
    what=${s#*|}
    kill -0 "$pid" 2>/dev/null || { echo "The session ended."; break; }
    echo
    echo "=== $name: $what"
    read -rp "Enter to start (s to skip): " ans </dev/tty
    [ "$ans" = s ] && continue
    report="$out/$name.txt"
    before=$(ticks "$pid")
    "$perf" record -q -F 999 -e cpu-clock --all-user -p "$pid" -o "$out/$name.data" -- sleep "$secs" 2>/dev/null
    after=$(ticks "$pid")
    echo "recorded; keep going a moment while the report is made"
    {
        echo "== $name: CPU per thread over ${secs} s (100% = one core)"
        join <(echo "$before" | sort) <(echo "$after" | sort) |
            awk -v hz="$hz" -v secs="$secs" '{ d = $5 - $3; total += d; if (d > 0) printf "  %-20s %5.1f%%\n", $2, 100 * d / hz / secs } END { printf "  %-20s %5.1f%%\n", "total", 100 * total / hz / secs }'
        echo "== by library"
        "$perf" report -i "$out/$name.data" --stdio -q --sort dso 2>/dev/null | head -15
        echo "== by function"
        "$perf" report -i "$out/$name.data" --stdio -q --sort dso,sym 2>/dev/null | head -40
    } >"$report"
    sed -n '1,/^== by library/p' "$report" | head -n -1
done

echo
echo "Done. Close the session window when you like, then tell Claude the profile is finished."
wait "$pid"
